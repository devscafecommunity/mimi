//! Long-term memory for the command line: texts kept by Pandora, found again by meaning.
//!
//! Pandora stores and compares vectors; the model server makes them. This module joins
//! the two: it embeds a text the way its embedding model wants it phrased, and turns
//! what is recalled into the lines a prompt is given.

use async_trait::async_trait;
use mimi_core::{
    Embedding, Memory, MemoryError, MemoryInventory, MemorySpace, PandoraClient, Recalled,
};
use thiserror::Error;

use crate::ai::{AdapterConfig, AdapterError, AdapterFactory, AdapterResult};
use crate::cli::error::CliError;

/// `off` keeps memories out of prompts. The `memory` commands work all the same.
pub const SWITCH_VAR: &str = "MIMI_MEMORY";
pub const LIMIT_VAR: &str = "MIMI_MEMORY_LIMIT";
pub const MIN_SIMILARITY_VAR: &str = "MIMI_MEMORY_MIN_SIMILARITY";
const OFF: &str = "off";

/// How many memories a prompt is given at most.
const DEFAULT_LIMIT: usize = 4;
/// With the default embedding model and its phrasings, the right memory of 22 questions
/// was never below 0.31, and 17 of 20 unrelated questions found nothing above 0.3.
const DEFAULT_MIN_SIMILARITY: f64 = 0.3;

/// What turns texts into vectors.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// The name of the model; vectors of two models are never compared.
    fn model(&self) -> &str;

    /// One vector per text, in the same order.
    async fn embed(&self, texts: &[String]) -> AdapterResult<Vec<Vec<f32>>>;
}

/// The embedding model of one of the configured adapters.
pub struct AdapterEmbedder {
    model: String,
    config: AdapterConfig,
}

impl AdapterEmbedder {
    /// The first adapter of the chain that has an embedding model.
    pub fn from_chain(adapters: &[AdapterConfig]) -> Option<Self> {
        Self::from_chain_with(adapters, |key| std::env::var(key).ok())
    }

    fn from_chain_with(
        adapters: &[AdapterConfig],
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        adapters.iter().find_map(|config| {
            config
                .embedding_model_with(&lookup)
                .map(|model| AdapterEmbedder {
                    model,
                    config: config.clone(),
                })
        })
    }
}

#[async_trait]
impl Embedder for AdapterEmbedder {
    fn model(&self) -> &str {
        &self.model
    }

    async fn embed(&self, texts: &[String]) -> AdapterResult<Vec<Vec<f32>>> {
        let adapter = AdapterFactory::create(&self.config).await?;
        let adapter = adapter.lock().await;
        adapter.embed(texts).await
    }
}

/// What an embedding model wants written before a text, by what the text is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Phrasing {
    question: &'static str,
    memory: &'static str,
}

const PLAIN: Phrasing = Phrasing {
    question: "",
    memory: "",
};

/// By the start of the model's name. Models that are not listed take the text as it is.
const PHRASINGS: &[(&str, Phrasing)] = &[(
    "embeddinggemma",
    Phrasing {
        question: "task: search result | query: ",
        memory: "title: none | text: ",
    },
)];

fn phrasing(model: &str) -> Phrasing {
    PHRASINGS
        .iter()
        .find(|(family, _)| model.starts_with(family))
        .map_or(PLAIN, |(_, phrasing)| *phrasing)
}

/// What a prompt is given from memory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecallSettings {
    pub enabled: bool,
    pub limit: usize,
    pub min_similarity: f64,
}

impl RecallSettings {
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let read = |key| lookup(key).map(|raw| raw.trim().to_string());
        RecallSettings {
            enabled: read(SWITCH_VAR).is_none_or(|value| !value.eq_ignore_ascii_case(OFF)),
            limit: read(LIMIT_VAR)
                .and_then(|raw| raw.parse().ok())
                .filter(|limit| *limit > 0)
                .unwrap_or(DEFAULT_LIMIT),
            min_similarity: read(MIN_SIMILARITY_VAR)
                .and_then(|raw| raw.parse().ok())
                .filter(|similarity| (-1.0..=1.0).contains(similarity))
                .unwrap_or(DEFAULT_MIN_SIMILARITY),
        }
    }
}

#[derive(Debug, Error)]
pub enum MemoryFailure {
    #[error("{0}")]
    Embedding(#[from] AdapterError),
    #[error("{0}")]
    Store(#[from] MemoryError),
    #[error(
        "memories are kept in Neo4j, which does not answer at {0}: start it with \
         `docker compose up -d neo4j`"
    )]
    NoGraph(String),
    #[error(
        "no adapter in use has an embedding model: memories need the local Ollama server \
         or OLLAMA_EMBED_MODEL"
    )]
    NoEmbedder,
}

impl From<MemoryFailure> for CliError {
    fn from(failure: MemoryFailure) -> Self {
        match failure {
            MemoryFailure::Embedding(error) => crate::ai::adapter_to_cli(error),
            MemoryFailure::Store(other @ MemoryError::OtherSpace { .. }) => CliError::ConfigError(
                format!("{other}: run `mimi memory reembed` to move them to the model in use"),
            ),
            MemoryFailure::Store(
                invalid @ (MemoryError::EmptyText
                | MemoryError::EmptyVector
                | MemoryError::Incomplete { .. }),
            ) => CliError::UsageError(invalid.to_string()),
            MemoryFailure::Store(store @ MemoryError::Store(_)) => {
                CliError::NetworkError(store.to_string())
            },
            graph @ MemoryFailure::NoGraph(_) => CliError::NetworkError(graph.to_string()),
            embedder @ MemoryFailure::NoEmbedder => CliError::ConfigError(embedder.to_string()),
        }
    }
}

pub type MemoryOutcome<T> = Result<T, MemoryFailure>;

/// Pandora's memories, with the model that embeds them.
pub struct LongTermMemory<'a> {
    pandora: &'a PandoraClient,
    embedder: &'a dyn Embedder,
}

impl<'a> LongTermMemory<'a> {
    pub fn new(pandora: &'a PandoraClient, embedder: &'a dyn Embedder) -> Self {
        LongTermMemory { pandora, embedder }
    }

    async fn vector(&self, prefix: &str, text: &str) -> MemoryOutcome<Vec<f32>> {
        let mut vectors = self.embedder.embed(&[format!("{prefix}{text}")]).await?;
        Ok(vectors.pop().unwrap_or_default())
    }

    fn embedding<'v>(&'v self, vector: &'v [f32]) -> Embedding<'v> {
        Embedding {
            model: self.embedder.model(),
            vector,
        }
    }

    pub async fn remember(&self, text: &str) -> MemoryOutcome<Memory> {
        if text.trim().is_empty() {
            return Err(MemoryError::EmptyText.into());
        }
        let phrasing = phrasing(self.embedder.model());
        let vector = self.vector(phrasing.memory, text.trim()).await?;
        Ok(self.pandora.remember(text, self.embedding(&vector)).await?)
    }

    /// The memories closest to `question`, closest first.
    pub async fn recall(
        &self,
        question: &str,
        limit: usize,
        min_similarity: f64,
    ) -> MemoryOutcome<Vec<Recalled>> {
        // Nothing stored: no reason to ask the model server for a vector.
        if self.pandora.memory_inventory().await?.count == 0 {
            return Ok(Vec::new());
        }
        let phrasing = phrasing(self.embedder.model());
        let vector = self.vector(phrasing.question, question).await?;
        Ok(self
            .pandora
            .recall(self.embedding(&vector), limit, min_similarity)
            .await?)
    }

    pub async fn list(&self, limit: usize) -> MemoryOutcome<Vec<Memory>> {
        Ok(self.pandora.memories(limit).await?)
    }

    pub async fn forget(&self, id: &str) -> MemoryOutcome<bool> {
        Ok(self.pandora.forget(id).await?)
    }

    pub async fn inventory(&self) -> MemoryOutcome<MemoryInventory> {
        Ok(self.pandora.memory_inventory().await?)
    }

    /// Embeds every memory again with the model in use. Returns how many were moved.
    pub async fn reembed(&self) -> MemoryOutcome<usize> {
        let memories = self.pandora.memories(usize::MAX).await?;
        if memories.is_empty() {
            return Ok(0);
        }

        let phrasing = phrasing(self.embedder.model());
        let texts: Vec<String> = memories
            .iter()
            .map(|memory| format!("{}{}", phrasing.memory, memory.text))
            .collect();
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(REEMBED_BATCH) {
            vectors.extend(self.embedder.embed(batch).await?);
        }

        let space = MemorySpace {
            model: self.embedder.model().to_string(),
            dimensions: vectors.first().map_or(0, Vec::len),
        };
        let ids = memories.into_iter().map(|memory| memory.id);
        Ok(self
            .pandora
            .reembed_memories(space, ids.zip(vectors).collect())
            .await?)
    }
}

/// Texts sent to the model server in one request when every memory is embedded again.
const REEMBED_BATCH: usize = 32;

/// What memory adds to the system context of `prompt`, when it adds anything.
///
/// A memory that cannot be consulted costs the answer a warning and nothing else.
pub async fn for_prompt(
    pandora: &PandoraClient,
    adapters: &[AdapterConfig],
    prompt: &str,
    settings: RecallSettings,
) -> Option<String> {
    let embedder = AdapterEmbedder::from_chain(adapters)?;
    recollect(pandora, &embedder, prompt, settings).await
}

async fn recollect(
    pandora: &PandoraClient,
    embedder: &dyn Embedder,
    prompt: &str,
    settings: RecallSettings,
) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    let recalled = LongTermMemory::new(pandora, embedder)
        .recall(prompt, settings.limit, settings.min_similarity)
        .await;
    match recalled {
        Ok(recalled) => prompt_block(&recalled),
        Err(failure) => {
            tracing::warn!(
                "the memories were not consulted: {}",
                CliError::from(failure)
            );
            None
        },
    }
}

/// The status line of memories switched off, which needs no look at the graph.
pub fn switched_off() -> String {
    format!("off ({SWITCH_VAR}={OFF})")
}

/// One line about the memory, for a status display.
pub async fn status_line(
    pandora: &PandoraClient,
    adapters: &[AdapterConfig],
    settings: RecallSettings,
) -> String {
    if !settings.enabled {
        return switched_off();
    }
    if !pandora.is_neo4j_connected() {
        return format!("off: Neo4j does not answer at {}", pandora.neo4j_uri());
    }
    let Some(embedder) = AdapterEmbedder::from_chain(adapters) else {
        return "off: no adapter in use has an embedding model".to_string();
    };
    match pandora.memory_inventory().await {
        Ok(inventory) => described(&inventory, embedder.model()),
        Err(error) => format!("unavailable: {error}"),
    }
}

fn described(inventory: &MemoryInventory, model: &str) -> String {
    let count = match inventory.count {
        1 => "1 memory".to_string(),
        count => format!("{count} memories"),
    };
    match &inventory.space {
        Some(space) if space.model != model => format!(
            "{count} embedded with {}, not with {model}: run `memory reembed`",
            space.model
        ),
        _ => format!("{count}, embedded with {model}"),
    }
}

/// The memories as lines for the model, or nothing when none was recalled.
pub fn prompt_block(recalled: &[Recalled]) -> Option<String> {
    if recalled.is_empty() {
        return None;
    }
    let lines: Vec<String> = recalled
        .iter()
        .map(|found| format!("- {}", found.memory.text.replace('\n', " ")))
        .collect();
    Some(format!(
        "The user asked you earlier to remember the following. Use what helps to answer \
         and do not mention the rest:\n{}",
        lines.join("\n")
    ))
}

/// A system context made of the parts that exist.
pub fn joined(parts: [Option<String>; 2]) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// Counts the words of a small vocabulary, so texts about the same thing are close.
    pub(crate) struct WordCounts {
        pub(crate) model: &'static str,
        pub(crate) vocabulary: &'static [&'static str],
        pub(crate) seen: Mutex<Vec<String>>,
    }

    impl WordCounts {
        pub(crate) fn new(model: &'static str, vocabulary: &'static [&'static str]) -> Self {
            WordCounts {
                model,
                vocabulary,
                seen: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn seen(&self) -> Vec<String> {
            self.seen.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Embedder for WordCounts {
        fn model(&self) -> &str {
            self.model
        }

        async fn embed(&self, texts: &[String]) -> AdapterResult<Vec<Vec<f32>>> {
            self.seen.lock().unwrap().extend(texts.iter().cloned());
            Ok(texts
                .iter()
                .map(|text| {
                    let text = text.to_lowercase();
                    self.vocabulary
                        .iter()
                        .map(|word| text.matches(word).count() as f32)
                        .collect()
                })
                .collect())
        }
    }

    pub(crate) struct Broken;

    #[async_trait]
    impl Embedder for Broken {
        fn model(&self) -> &str {
            "broken"
        }

        async fn embed(&self, _texts: &[String]) -> AdapterResult<Vec<Vec<f32>>> {
            Err(AdapterError::NetworkError(
                "cannot reach Ollama".to_string(),
            ))
        }
    }

    pub(crate) async fn pandora() -> PandoraClient {
        PandoraClient::with_config(mimi_core::Neo4jConfig {
            uri: "bolt://127.0.0.1:1".to_string(),
            ..mimi_core::Neo4jConfig::default()
        })
        .await
        .expect("a client without a graph")
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{pandora, Broken, WordCounts};
    use super::*;

    const WORDS: &[&str] = &["door", "code", "dog", "name", "port", "server"];

    fn config(adapter_type: &str, endpoint: &str) -> AdapterConfig {
        AdapterConfig {
            adapter_type: adapter_type.to_string(),
            api_key: None,
            endpoint: Some(endpoint.to_string()),
            timeout_ms: 1000,
            max_retries: 0,
            model: "chat-model".to_string(),
        }
    }

    #[tokio::test]
    async fn test_what_was_remembered_is_recalled_by_what_it_is_about() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &embedder);
        memory.remember("The door code is 5829.").await.unwrap();
        memory
            .remember("The dog has the name Faísca.")
            .await
            .unwrap();
        memory
            .remember("The server listens on port 8443.")
            .await
            .unwrap();

        let found = memory
            .recall("What is the name of the dog?", 2, 0.3)
            .await
            .unwrap();

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].memory.text, "The dog has the name Faísca.");
    }

    #[tokio::test]
    async fn test_a_question_about_nothing_stored_recalls_nothing() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &embedder);
        memory.remember("The door code is 5829.").await.unwrap();

        let found = memory.recall("Which port?", 4, 0.3).await.unwrap();

        assert_eq!(found, []);
    }

    #[tokio::test]
    async fn test_an_empty_store_is_not_worth_a_request_to_the_model_server() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &embedder);

        let found = memory
            .recall("What is the door code?", 4, 0.3)
            .await
            .unwrap();

        assert_eq!(found, []);
        assert_eq!(embedder.seen(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn test_texts_are_phrased_the_way_the_embedding_model_wants() {
        let pandora = pandora().await;
        let gemma = WordCounts::new("embeddinggemma:300m-qat-q8_0", WORDS);
        let memory = LongTermMemory::new(&pandora, &gemma);

        memory.remember("  The door code is 5829. ").await.unwrap();
        memory.recall("door code?", 1, 0.0).await.unwrap();

        assert_eq!(
            gemma.seen(),
            [
                "title: none | text: The door code is 5829.",
                "task: search result | query: door code?",
            ]
        );
        // The memory itself is the text as it was told.
        assert_eq!(
            memory.list(5).await.unwrap()[0].text,
            "The door code is 5829."
        );
    }

    #[test]
    fn test_only_listed_models_get_a_phrasing() {
        assert_eq!(phrasing("bge-m3:567m-fp16"), PLAIN);
        assert_eq!(phrasing("nomic-embed-text"), PLAIN);
        assert_ne!(phrasing("embeddinggemma:300m-qat-q8_0"), PLAIN);
        assert_ne!(phrasing("embeddinggemma"), PLAIN);
    }

    #[tokio::test]
    async fn test_a_failing_model_server_is_reported_and_nothing_is_stored() {
        let pandora = pandora().await;
        let memory = LongTermMemory::new(&pandora, &Broken);

        let failure = memory.remember("The door code is 5829.").await.unwrap_err();

        assert!(matches!(failure, MemoryFailure::Embedding(_)), "{failure}");
        assert_eq!(CliError::from(failure).exit_code(), 4);
        assert_eq!(memory.inventory().await.unwrap().count, 0);
    }

    #[tokio::test]
    async fn test_blank_text_is_refused_before_anything_is_embedded() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &embedder);

        let failure = memory.remember("  \n ").await.unwrap_err();

        assert_eq!(CliError::from(failure).exit_code(), 2);
        assert_eq!(embedder.seen(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn test_another_embedding_model_is_told_apart_and_reembedding_moves_the_memories() {
        let pandora = pandora().await;
        let first = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &first);
        memory.remember("The door code is 5829.").await.unwrap();
        memory
            .remember("The dog has the name Faísca.")
            .await
            .unwrap();

        // Another model: other dimensions, and it wants its texts phrased.
        let second = WordCounts::new("embeddinggemma-test", &["door", "dog"]);
        let moved_memory = LongTermMemory::new(&pandora, &second);
        let refused = moved_memory.recall("the dog?", 1, 0.0).await.unwrap_err();
        let told = CliError::from(refused);
        assert_eq!(told.exit_code(), 3);
        assert!(told.to_string().contains("mimi memory reembed"), "{told}");

        assert_eq!(moved_memory.reembed().await.unwrap(), 2);

        assert!(second
            .seen()
            .contains(&"title: none | text: The dog has the name Faísca.".to_string()));
        let found = moved_memory.recall("the dog?", 1, 0.5).await.unwrap();
        assert_eq!(found[0].memory.text, "The dog has the name Faísca.");
        assert_eq!(
            moved_memory.inventory().await.unwrap().space,
            Some(MemorySpace {
                model: "embeddinggemma-test".to_string(),
                dimensions: 2
            })
        );
    }

    #[tokio::test]
    async fn test_reembedding_nothing_moves_nothing() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);

        let moved = LongTermMemory::new(&pandora, &embedder).reembed().await;

        assert_eq!(moved.unwrap(), 0);
        assert_eq!(embedder.seen(), Vec::<String>::new());
    }

    #[test]
    fn test_the_embedder_is_the_first_adapter_with_an_embedding_model() {
        let cloud = config("ollama", "https://ollama.com");
        let gemini = config("gemini", "https://generativelanguage.googleapis.com");
        let local = config("ollama", "http://localhost:11434");
        let unset = |_: &str| None;

        let found = AdapterEmbedder::from_chain_with(
            &[cloud.clone(), gemini.clone(), local.clone()],
            unset,
        )
        .expect("the local server embeds");
        assert_eq!(found.model(), "embeddinggemma:300m-qat-q8_0");
        assert_eq!(found.config.endpoint, local.endpoint);

        assert!(AdapterEmbedder::from_chain_with(&[cloud.clone(), gemini], unset).is_none());

        // A model named in the environment makes any Ollama server an embedder.
        let named = |key: &str| (key == "OLLAMA_EMBED_MODEL").then(|| "bge-m3".to_string());
        let found = AdapterEmbedder::from_chain_with(&[cloud.clone(), local], named).unwrap();
        assert_eq!(found.model(), "bge-m3");
        assert_eq!(found.config.endpoint, cloud.endpoint);
    }

    #[test]
    fn test_recall_settings_come_from_the_environment_when_they_make_sense() {
        let with = |pairs: &'static [(&'static str, &'static str)]| {
            RecallSettings::from_lookup(move |key| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.to_string())
            })
        };
        let defaults = RecallSettings {
            enabled: true,
            limit: DEFAULT_LIMIT,
            min_similarity: DEFAULT_MIN_SIMILARITY,
        };

        assert_eq!(with(&[]), defaults);
        assert!(!with(&[(SWITCH_VAR, "off")]).enabled);
        assert!(!with(&[(SWITCH_VAR, " OFF ")]).enabled);
        assert!(with(&[(SWITCH_VAR, "on")]).enabled);
        assert!(with(&[(SWITCH_VAR, "")]).enabled);
        assert_eq!(with(&[(LIMIT_VAR, "2")]).limit, 2);
        assert_eq!(with(&[(LIMIT_VAR, "0")]).limit, DEFAULT_LIMIT);
        assert_eq!(with(&[(LIMIT_VAR, "many")]).limit, DEFAULT_LIMIT);
        assert_eq!(with(&[(MIN_SIMILARITY_VAR, "0.45")]).min_similarity, 0.45);
        assert_eq!(with(&[(MIN_SIMILARITY_VAR, "-1")]).min_similarity, -1.0);
        assert_eq!(
            with(&[(MIN_SIMILARITY_VAR, "3")]).min_similarity,
            DEFAULT_MIN_SIMILARITY
        );
        assert_eq!(
            with(&[(MIN_SIMILARITY_VAR, "close")]).min_similarity,
            DEFAULT_MIN_SIMILARITY
        );
    }

    #[test]
    fn test_the_prompt_block_lists_the_memories_and_is_absent_without_any() {
        let recalled = |text: &str| Recalled {
            memory: Memory {
                id: "mem:1".to_string(),
                text: text.to_string(),
                created_at: Default::default(),
            },
            similarity: 0.8,
        };

        assert_eq!(prompt_block(&[]), None);
        let block = prompt_block(&[recalled("The door code is 5829."), recalled("two\nlines")])
            .expect("a block");
        assert!(
            block.ends_with(":\n- The door code is 5829.\n- two lines"),
            "{block}"
        );
    }

    #[tokio::test]
    async fn test_a_prompt_is_given_the_memories_that_are_close_to_it() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &embedder);
        memory.remember("The door code is 5829.").await.unwrap();
        memory
            .remember("The dog has the name Faísca.")
            .await
            .unwrap();
        let settings = RecallSettings::from_lookup(|_| None);

        let about_the_door = recollect(&pandora, &embedder, "the door code?", settings).await;
        let about_nothing = recollect(&pandora, &embedder, "hello there", settings).await;

        let block = about_the_door.expect("the door is remembered");
        assert!(block.contains("- The door code is 5829."), "{block}");
        assert!(!block.contains("Faísca"), "{block}");
        assert_eq!(about_nothing, None);
    }

    #[tokio::test]
    async fn test_a_prompt_gets_at_most_the_limit_of_memories() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        let memory = LongTermMemory::new(&pandora, &embedder);
        for number in 1..=6 {
            let text = format!("Door {number} has the code {number}{number}.");
            memory.remember(&text).await.unwrap();
        }
        let settings = RecallSettings {
            limit: 2,
            ..RecallSettings::from_lookup(|_| None)
        };

        let block = recollect(&pandora, &embedder, "the door code?", settings)
            .await
            .expect("doors are remembered");

        assert_eq!(
            block.lines().filter(|line| line.starts_with("- ")).count(),
            2
        );
    }

    #[tokio::test]
    async fn test_memory_that_cannot_be_consulted_does_not_stop_the_prompt() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        LongTermMemory::new(&pandora, &embedder)
            .remember("The door code is 5829.")
            .await
            .unwrap();
        let settings = RecallSettings::from_lookup(|_| None);

        let model_server_down = recollect(&pandora, &Broken, "the door code?", settings).await;

        assert_eq!(model_server_down, None);
    }

    #[tokio::test]
    async fn test_switched_off_no_prompt_is_given_memories() {
        let pandora = pandora().await;
        let embedder = WordCounts::new("plain-embedder", WORDS);
        LongTermMemory::new(&pandora, &embedder)
            .remember("The door code is 5829.")
            .await
            .unwrap();
        let asked_before = embedder.seen().len();
        let adapters = [config("ollama", "http://127.0.0.1:1")];
        let off = RecallSettings::from_lookup(|key| (key == SWITCH_VAR).then(|| "off".into()));

        let given = recollect(&pandora, &embedder, "the door code?", off).await;

        assert_eq!(given, None);
        assert_eq!(embedder.seen().len(), asked_before, "nothing is embedded");
        assert_eq!(
            status_line(&pandora, &adapters, off).await,
            "off (MIMI_MEMORY=off)"
        );
    }

    #[tokio::test]
    async fn test_the_status_says_why_memory_is_off_without_the_graph() {
        let pandora = pandora().await;
        let adapters = [config("ollama", "http://127.0.0.1:1")];
        let on = RecallSettings::from_lookup(|_| None);

        assert_eq!(
            status_line(&pandora, &adapters, on).await,
            "off: Neo4j does not answer at bolt://127.0.0.1:1"
        );
    }

    #[test]
    fn test_the_inventory_is_described_with_the_model_it_needs() {
        let inventory = |count, model: Option<&str>| MemoryInventory {
            count,
            space: model.map(|model| MemorySpace {
                model: model.to_string(),
                dimensions: 768,
            }),
        };

        assert_eq!(
            described(&inventory(0, None), "gemma"),
            "0 memories, embedded with gemma"
        );
        assert_eq!(
            described(&inventory(1, Some("gemma")), "gemma"),
            "1 memory, embedded with gemma"
        );
        assert_eq!(
            described(&inventory(3, Some("bge-m3")), "gemma"),
            "3 memories embedded with bge-m3, not with gemma: run `memory reembed`"
        );
    }

    #[test]
    fn test_a_system_context_is_made_of_the_parts_that_exist() {
        let text = |value: &str| Some(value.to_string());

        assert_eq!(joined([None, None]), None);
        assert_eq!(joined([text("graph"), None]), text("graph"));
        assert_eq!(joined([None, text("memories")]), text("memories"));
        assert_eq!(
            joined([text("graph"), text("memories")]),
            text("graph\n\nmemories")
        );
    }
}
