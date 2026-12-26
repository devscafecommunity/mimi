//! What answers in the window: MiMi's models and memories, behind a trait so the
//! window can be driven in tests without them.

use std::sync::Arc;

use iced::futures::channel::mpsc;
use iced::futures::future::BoxFuture;
use iced::futures::stream::{self, BoxStream};
use iced::futures::{FutureExt, StreamExt};
use mimi_cli::ai::{
    resolve_adapter_chain, stream_ai_with_fallback, AdapterConfig, AdapterFactory, AiRequest,
    Exchange,
};
use mimi_cli::loader::ConfigLoader;
use mimi_cli::memory::{self, RecallSettings};
use mimi_cli::repl::Conversation;
use mimi_core::{circuit_breakers, PandoraClient};
use tokio::sync::OnceCell;

use crate::tools::{ModuleTools, PlayControl, PLAY_MODULE};

/// A message to answer, with the conversation it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub message: String,
    /// What was said before, oldest first.
    pub history: Vec<Exchange>,
}

/// What happens while a turn is answered. The last event is `Done` or `Failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The next piece of the answer.
    Piece(String),
    /// The answer is complete.
    Done {
        /// Tokens of the whole request, history included, by the server's count.
        tokens_used: u32,
        /// Tokens the conversation may take before its oldest part is forgotten.
        budget: u32,
    },
    /// No answer, or no more of it, with the reason.
    Failed(String),
    /// This turn's own message started or stopped the "play together" loop.
    PlayControl(PlayControl),
}

/// What the window shows about the model and the memories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The model and where it runs.
    pub model: String,
    /// Why the model server cannot be asked, when it cannot.
    pub trouble: Option<String>,
    pub memory: String,
    /// How many modules were found, and which.
    pub modules: String,
}

/// The goal the "play together" loop is given every turn.
const PLAY_GOAL: &str = "Keep the core alive and grow the base: build useful blocks \
    near the core, keep an eye on resources and incoming enemies, and talk in the \
    game's chat sometimes. If you are not yet joined as a real player (see below), \
    joining comes first, before anything else -- use `join_game` (harmless and fast \
    to call again if already joined). If you had joined before and lost the \
    connection (player_status says so plainly, kicked or the server closed), do not \
    try to rejoin on your own every turn -- just say so plainly and wait; only use \
    `join_game` again if asked to. Once joined, play through `move` and \
    `build_live`, which make you actually present and visible in the game, not the \
    read-only `build`/`build_candidates` tools, which only edit through the gateway \
    and never make you an in-game player. The situation given to you already \
    names a few free spots near the core (with coordinates ready for `move` and \
    `build_live` directly, and how far each is from where the player is) -- these \
    are options, not an instruction: look at what is actually needed right now \
    (resources running low, a gap in defenses, enemies closing in from some \
    direction) and pick the one that fits, or none of them if something else \
    matters more. Doing the same thing the player is already doing, in the same \
    spot, is rarely it. Decide the single most useful thing to do right now.";

pub trait Brain: Send + Sync + 'static {
    fn status(&self) -> BoxFuture<'static, Status>;

    /// Answers `turn`, piece by piece.
    fn answer(&self, turn: Turn) -> BoxStream<'static, Event>;

    /// One turn of playing [`PLAY_MODULE`] on its own, toward [`PLAY_GOAL`]. `host`
    /// and `port` name a game already running, when the conversation gave them.
    /// Never fails outright: the line returned says what was done, or what went
    /// wrong.
    fn play_turn(&self, host: Option<String>, port: Option<u16>) -> BoxFuture<'static, String>;
}

/// The models and memories the `mimi` command uses, configured the same way.
#[derive(Clone)]
pub struct Mimi {
    /// Where memories are kept. Opened with the first turn or status that needs it.
    pandora: Arc<OnceCell<PandoraClient>>,
    recall: RecallSettings,
    /// The modules found and their tools, discovered once and kept for the window's
    /// whole life: adding a module needs a restart, like the recipients list does.
    modules: Arc<OnceCell<ModuleTools>>,
}

impl Mimi {
    pub fn from_env() -> Self {
        Mimi {
            pandora: Arc::default(),
            recall: RecallSettings::from_env(),
            modules: Arc::default(),
        }
    }

    async fn pandora(&self) -> Result<&PandoraClient, String> {
        self.pandora
            .get_or_try_init(PandoraClient::new)
            .await
            .map_err(|error| error.to_string())
    }

    async fn modules(&self) -> &ModuleTools {
        self.modules.get_or_init(ModuleTools::discover).await
    }

    async fn check(&self) -> Status {
        let adapters = match adapters() {
            Ok(adapters) => adapters,
            Err(trouble) => return Status::unconfigured(trouble),
        };
        let Some(primary) = adapters.first() else {
            return Status::unconfigured("no AI adapter is configured".to_string());
        };

        Status {
            model: primary.described(),
            trouble: health(primary).await.err(),
            memory: self.memory(&adapters).await,
            modules: self.modules().await.summary(),
        }
    }

    /// One line about the memories. Switched off, the graph is not even looked for.
    async fn memory(&self, adapters: &[AdapterConfig]) -> String {
        if !self.recall.enabled {
            return memory::switched_off();
        }
        match self.pandora().await {
            Ok(pandora) => memory::status_line(pandora, adapters, self.recall).await,
            Err(trouble) => format!("unavailable: {trouble}"),
        }
    }

    /// Streams the answer into `pieces` and returns how the turn ended.
    async fn respond(&self, turn: Turn, pieces: &mpsc::UnboundedSender<Event>) -> Event {
        let adapters = match adapters() {
            Ok(adapters) => adapters,
            Err(trouble) => return Event::Failed(trouble),
        };
        let modules = self.modules().await;
        let used = modules
            .maybe_use(&turn.message, &turn.history, &adapters)
            .await;
        if let Some(control) = used.as_ref().and_then(|used| used.play.clone()) {
            // The window acts on this before the text itself, that describes it,
            // arrives: starting or stopping the loop does not wait for the answer.
            let _ = pieces.unbounded_send(Event::PlayControl(control));
        }
        let remembered = self.remembered(&adapters, &turn.message).await;
        let system_context = join(
            modules.capability_note().as_deref(),
            used.as_ref().map(|used| used.context.as_str()),
            remembered.as_deref(),
        );
        let request = AiRequest {
            history: turn.history,
            system_context,
            ..AiRequest::new(turn.message)
        };

        let mut on_text = |text: &str| {
            // The window closing mid-answer leaves nobody to tell.
            let _ = pieces.unbounded_send(Event::Piece(text.to_string()));
        };
        let answered =
            stream_ai_with_fallback(&circuit_breakers().ai, &adapters, request, &mut on_text).await;
        match answered {
            Ok(response) => Event::Done {
                tokens_used: response.tokens_used,
                budget: Conversation::budget(&adapters),
            },
            Err(error) => Event::Failed(error.to_string()),
        }
    }

    /// What the memories add to the prompt. Memories that cannot be consulted cost
    /// the answer nothing but a warning in the log.
    async fn remembered(&self, adapters: &[AdapterConfig], message: &str) -> Option<String> {
        if !self.recall.enabled {
            return None;
        }
        match self.pandora().await {
            Ok(pandora) => memory::for_prompt(pandora, adapters, message, self.recall).await,
            Err(trouble) => {
                tracing::warn!("the memories were not consulted: {trouble}");
                None
            },
        }
    }

    /// One turn of [`PLAY_MODULE`] toward [`PLAY_GOAL`]. `host`/`port` name a game
    /// already running, when the conversation gave them: told to the model as part
    /// of the goal, so it passes them on every tool call this turn.
    async fn play(&self, host: Option<String>, port: Option<u16>) -> String {
        let adapters = match adapters() {
            Ok(adapters) => adapters,
            Err(trouble) => return format!("the model is not reachable: {trouble}"),
        };
        match self.modules().await.module(PLAY_MODULE) {
            Some(module) => {
                let goal = play_goal(host, port);
                mimi_cli::ai::play_turn(module, &goal, &adapters).await
            },
            None => format!("there is no `{PLAY_MODULE}` module installed"),
        }
    }
}

/// [`PLAY_GOAL`], with a line naming the game's host/port when the conversation gave
/// them, so the model passes them on every tool call of the turn (matched to
/// whichever argument names that tool's own schema uses, e.g. `game_host`/`game_port`
/// for `join_game` versus `host`/`port` for the gateway's own tools).
fn play_goal(host: Option<String>, port: Option<u16>) -> String {
    if host.is_none() && port.is_none() {
        return PLAY_GOAL.to_string();
    }
    let mut named = String::from(" The game to join or already running is at");
    if let Some(host) = &host {
        named.push_str(&format!(" address {host}"));
    }
    if let Some(port) = port {
        named.push_str(&format!(", port {port}"));
    }
    named.push_str(
        ": pass this on every tool call this turn, as whichever argument names that \
         tool's own schema asks for.",
    );
    format!("{PLAY_GOAL}{named}")
}

impl Status {
    fn unconfigured(trouble: String) -> Self {
        Status {
            model: "no model".to_string(),
            trouble: Some(trouble),
            memory: "off".to_string(),
            modules: "not looked at: no model is configured".to_string(),
        }
    }
}

/// `system_context` is everything there is to say before the user's message, kept in
/// this order: what MiMi can do with its modules (standing, every turn), the result
/// of a tool used this turn, and what the memories add.
fn join(
    capability: Option<&str>,
    tool_context: Option<&str>,
    memory_context: Option<&str>,
) -> Option<String> {
    let parts: Vec<&str> = [capability, tool_context, memory_context]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn adapters() -> Result<Vec<AdapterConfig>, String> {
    let file = ConfigLoader::load(None).map_err(|error| error.to_string())?;
    resolve_adapter_chain(&file).map_err(|error| error.to_string())
}

async fn health(adapter: &AdapterConfig) -> Result<(), String> {
    let shared = AdapterFactory::create(adapter)
        .await
        .map_err(|error| error.to_string())?;
    let guard = shared.lock().await;
    guard
        .health_check()
        .await
        .map_err(|error| error.to_string())
}

impl Brain for Mimi {
    fn status(&self) -> BoxFuture<'static, Status> {
        let mimi = self.clone();
        async move { mimi.check().await }.boxed()
    }

    fn answer(&self, turn: Turn) -> BoxStream<'static, Event> {
        let mimi = self.clone();
        let (pieces, events) = mpsc::unbounded();
        // The end of the turn goes through the same channel as its pieces, so it
        // arrives after them. The channel closes when the work is over.
        let work = async move {
            let ending = mimi.respond(turn, &pieces).await;
            let _ = pieces.unbounded_send(ending);
        };
        let silent = stream::once(work).filter_map(|()| async { None });
        stream::select(events, silent).boxed()
    }

    fn play_turn(&self, host: Option<String>, port: Option<u16>) -> BoxFuture<'static, String> {
        let mimi = self.clone();
        async move { mimi.play(host, port).await }.boxed()
    }
}
