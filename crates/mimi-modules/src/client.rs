//! Speaking with a running module.

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::error::{ModuleError, ModuleResult};
use crate::manifest::{self, Module};
use crate::protocol::{self, Dialect, Era, Incoming, Refusal, Tool, ToolOutcome};

/// Variables a module inherits. Everything else it needs is named in its manifest, so
/// the keys and passwords in MiMi's environment stay with MiMi.
const INHERITED: [&str; 12] = [
    "PATH",
    "HOME",
    "USER",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SystemRoot",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];
/// Lines of a module's standard error kept to explain why it stopped.
const STDERR_LINES: usize = 15;
/// Pages of tools read before the list is taken as endless.
const MAX_PAGES: usize = 50;
/// How long a module gets to leave by itself once its input is closed.
const LEAVE: Duration = Duration::from_secs(2);
/// How long the last lines of a module that stopped are waited for.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// The lines to and from a module, whatever carries them.
pub struct Connection<R, W> {
    module: String,
    from: R,
    to: W,
    dialect: Dialect,
    next_id: u64,
    /// What the module wrote to its standard error, to explain why it stopped.
    said: Said,
}

/// The last lines of a module's standard error, and the task that reads them.
#[derive(Default)]
struct Said {
    lines: Arc<Mutex<VecDeque<String>>>,
    reader: Option<JoinHandle<()>>,
}

impl<R, W> Connection<R, W>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    /// The lines of a module nothing is known about yet.
    pub fn new(module: &str, from: R, to: W) -> Self {
        Connection {
            module: module.to_string(),
            from,
            to,
            dialect: Dialect::Modern,
            next_id: 0,
            said: Said::default(),
        }
    }

    /// Finds out how the module at the other end is spoken to, with a handshake when it
    /// is of the legacy era.
    pub async fn open(mut self, era: manifest::Era, startup: Duration) -> ModuleResult<Self> {
        let era = match era {
            manifest::Era::Modern => Era::Modern,
            manifest::Era::Legacy => Era::Legacy,
            manifest::Era::Auto => self.probe(startup).await?,
        };
        match era {
            Era::Modern => Ok(self),
            Era::Legacy => {
                self.shake_hands(startup).await?;
                Ok(self)
            },
            Era::Unknown(offered) => Err(ModuleError::Version {
                module: self.module,
                offered: offered.join(", "),
            }),
        }
    }

    /// Asks the module which versions it speaks. Silence is an answer: a legacy module
    /// may ignore what comes before its handshake.
    async fn probe(&mut self, wait: Duration) -> ModuleResult<Era> {
        let id = self.send("server/discover", json!({})).await?;
        let reply = match timeout(wait, self.answer_to(id)).await {
            Ok(reply) => Some(reply?),
            Err(_) => None,
        };
        Ok(protocol::era_of(reply.as_ref()))
    }

    async fn shake_hands(&mut self, wait: Duration) -> ModuleResult<()> {
        self.dialect = Dialect::Legacy;
        let result = self
            .request("initialize", protocol::initialize_params(), wait)
            .await?;
        if let Err(offered) = protocol::agreed_version(&result) {
            return Err(ModuleError::Version {
                module: self.module.clone(),
                offered,
            });
        }
        self.write(&protocol::notification(
            "notifications/initialized",
            json!({}),
        ))
        .await
    }

    /// Every tool of the module, in the module's order.
    pub async fn tools(&mut self, wait: Duration) -> ModuleResult<Vec<Tool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = cursor
                .take()
                .map_or(json!({}), |cursor| json!({ "cursor": cursor }));
            let result = self.request("tools/list", params, wait).await?;
            let (page, next) =
                protocol::tools_page(&result).map_err(|reason| self.broken(reason))?;
            tools.extend(page);
            match next {
                Some(next) => cursor = Some(next),
                None => return Ok(tools),
            }
        }
        Err(self.broken(format!(
            "its list of tools does not end after {MAX_PAGES} pages"
        )))
    }

    /// Runs a tool. A tool that reports a failure is an outcome, not an error.
    pub async fn call(
        &mut self,
        tool: &str,
        arguments: Value,
        wait: Duration,
    ) -> ModuleResult<ToolOutcome> {
        let params = json!({ "name": tool, "arguments": arguments });
        let result = self.request("tools/call", params, wait).await?;
        protocol::outcome(&result).map_err(|reason| self.broken(reason))
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> ModuleResult<Value> {
        let id = self.send(method, params).await?;
        let reply = match timeout(wait, self.answer_to(id)).await {
            Ok(reply) => reply?,
            Err(_) => {
                // Tell the module to stop working on what nobody waits for.
                let cancelled = json!({ "requestId": id, "reason": "timed out" });
                let _ = self
                    .write(&protocol::notification(
                        "notifications/cancelled",
                        cancelled,
                    ))
                    .await;
                return Err(ModuleError::Timeout {
                    module: self.module.clone(),
                    what: method.to_string(),
                    seconds: wait.as_secs(),
                });
            },
        };
        reply.map_err(|refusal: Refusal| ModuleError::Refused {
            module: self.module.clone(),
            method: method.to_string(),
            code: refusal.code,
            message: refusal.message,
        })
    }

    async fn send(&mut self, method: &str, params: Value) -> ModuleResult<u64> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(&protocol::request(id, method, params, self.dialect))
            .await?;
        Ok(id)
    }

    async fn write(&mut self, message: &Value) -> ModuleResult<()> {
        // One message per line: the encoder never writes a raw newline inside one.
        let line = format!("{message}\n");
        let written = async {
            self.to.write_all(line.as_bytes()).await?;
            self.to.flush().await
        };
        match written.await {
            Ok(()) => Ok(()),
            Err(_) => Err(self.gone().await),
        }
    }

    /// Reads until the answer to request `id`, passing over what the module says in
    /// between.
    async fn answer_to(&mut self, id: u64) -> ModuleResult<Result<Value, Refusal>> {
        loop {
            let mut line = String::new();
            if !matches!(self.from.read_line(&mut line).await, Ok(read) if read > 0) {
                return Err(self.gone().await);
            }
            if line.trim().is_empty() {
                continue;
            }
            let message = protocol::incoming(&line);
            match message.map_err(|reason| self.broken(format!("it wrote {reason}")))? {
                Incoming::Answer(answered, reply) if answered == id => return Ok(reply),
                // The answer to a request that was given up on.
                Incoming::Answer(..) | Incoming::Notification => {},
                // Only a legacy module may ask; a modern one is not to be answered.
                Incoming::Request { id, method } if self.dialect == Dialect::Legacy => {
                    self.write(&protocol::refusal(&id, &method)).await?;
                },
                Incoming::Request { .. } => {},
            }
        }
    }

    fn broken(&self, reason: String) -> ModuleError {
        ModuleError::Protocol {
            module: self.module.clone(),
            reason,
        }
    }

    /// The module is gone. Its last words may still be on their way, so they are waited
    /// for a moment.
    async fn gone(&mut self) -> ModuleError {
        if let Some(reader) = self.said.reader.take() {
            let _ = timeout(LAST_WORDS, reader).await;
        }
        let lines = self.said.lines.lock();
        ModuleError::Exited {
            module: self.module.clone(),
            stderr: lines
                .map(|lines| Vec::from(lines.clone()).join("\n"))
                .unwrap_or_default(),
        }
    }
}

/// A module running as a process, for as long as this lives.
pub struct Session {
    module: Module,
    child: Child,
    connection: Connection<BufReader<ChildStdout>, ChildStdin>,
}

impl Session {
    /// Starts the module's program and finds out how to speak with it.
    pub async fn start(module: &Module) -> ModuleResult<Self> {
        let failed = |reason: String| ModuleError::Spawn {
            module: module.name.clone(),
            command: module.command_line(),
            reason,
        };

        let (program, arguments) = module
            .command
            .split_first()
            .ok_or_else(|| failed("the command is empty".to_string()))?;
        let inherited = INHERITED
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (name.to_string(), value)));
        let mut child = Command::new(program)
            .args(arguments)
            .current_dir(&module.dir)
            .env_clear()
            .envs(inherited)
            .envs(&module.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| failed(error.to_string()))?;

        let piped = "the program's streams could not be opened".to_string();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(failed(piped));
        };

        let lines = Arc::new(Mutex::new(VecDeque::new()));
        let mut connection = Connection::new(&module.name, BufReader::new(stdout), stdin);
        connection.said = Said {
            reader: Some(tokio::spawn(keep_tail(stderr, lines.clone()))),
            lines,
        };
        let connection = connection.open(module.era, module.startup).await?;

        Ok(Session {
            module: module.clone(),
            child,
            connection,
        })
    }

    pub async fn tools(&mut self) -> ModuleResult<Vec<Tool>> {
        self.connection.tools(self.module.call).await
    }

    pub async fn call(&mut self, tool: &str, arguments: Value) -> ModuleResult<ToolOutcome> {
        self.connection
            .call(tool, arguments, self.module.call)
            .await
    }

    /// Lets the module leave by closing its input, and stops it if it stays.
    pub async fn close(self) {
        let Session {
            mut child,
            connection,
            ..
        } = self;
        drop(connection);
        if timeout(LEAVE, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }
}

/// Keeps the last lines a module wrote to its standard error.
async fn keep_tail(stderr: impl AsyncRead + Unpin, said: Arc<Mutex<VecDeque<String>>>) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(mut said) = said.lock() else {
            return;
        };
        if said.len() == STDERR_LINES {
            said.pop_front();
        }
        said.push_back(line);
    }
}
