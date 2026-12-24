//! What Pandora was told to remember, found again by meaning.
//!
//! A memory is a short text kept with its embedding. Recall compares the embedding of a
//! question with the stored ones and returns the closest texts. Pandora does not compute
//! embeddings: the caller brings them, together with the name of the model that made
//! them, because vectors from two models cannot be compared.
//!
//! With Neo4j the memories are `Memory` nodes behind a vector index and outlive the
//! process. Without it they live in the client and end with it.

use chrono::{DateTime, TimeZone, Utc};
use neo4rs::{Graph, Query};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::pandora_client::{PandoraBackend, PandoraClient};

const SPACE_ID: &str = "meta:memory-space";
const INDEX: &str = "memory_embedding";
/// Seconds to wait for a vector index that was just created.
const INDEX_WAIT_SECS: i64 = 30;

/// One thing Pandora was told to remember.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub text: String,
    pub created_at: DateTime<Utc>,
}

/// A memory found for a question, with how close it is: 1 is the same meaning, 0 is
/// unrelated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recalled {
    pub memory: Memory,
    pub similarity: f64,
}

/// A text as an embedding model sees it.
#[derive(Debug, Clone, Copy)]
pub struct Embedding<'a> {
    pub model: &'a str,
    pub vector: &'a [f32],
}

impl Embedding<'_> {
    fn space(&self) -> MemorySpace {
        MemorySpace {
            model: self.model.to_string(),
            dimensions: self.vector.len(),
        }
    }
}

/// The model whose vectors the stored memories hold. Only vectors of the same space
/// can be compared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySpace {
    pub model: String,
    pub dimensions: usize,
}

/// What is stored, for a status line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryInventory {
    pub space: Option<MemorySpace>,
    pub count: usize,
}

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error(
        "the memories were stored with {} ({} dimensions) and cannot be compared with {} ({} dimensions)",
        .stored.model, .stored.dimensions, .given.model, .given.dimensions
    )]
    OtherSpace {
        stored: MemorySpace,
        given: MemorySpace,
    },
    #[error("there is nothing to remember in an empty text")]
    EmptyText,
    #[error("an embedding without dimensions cannot be compared")]
    EmptyVector,
    #[error("{count} memories are stored and {given} embeddings were given for them")]
    Incomplete { count: usize, given: usize },
    #[error("memory store: {0}")]
    Store(String),
}

pub type MemoryResult<T> = Result<T, MemoryError>;

fn store(err: impl std::fmt::Display) -> MemoryError {
    MemoryError::Store(err.to_string())
}

/// The same text is the same memory: the id is a hash of the text, spaces aside.
fn memory_id(text: &str) -> String {
    // FNV-1a, which gives the same value on every platform and compiler version.
    let hash = text
        .split_whitespace()
        .flat_map(|word| word.bytes().chain(std::iter::once(b' ')))
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("mem:{hash:016x}")
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let (dot, norm_a, norm_b) = a
        .iter()
        .zip(b)
        .fold((0.0, 0.0, 0.0), |(dot, na, nb), (x, y)| {
            let (x, y) = (f64::from(*x), f64::from(*y));
            (dot + x * y, na + x * x, nb + y * y)
        });
    let norms = (norm_a * norm_b).sqrt();
    if norms == 0.0 {
        0.0
    } else {
        dot / norms
    }
}

fn checked(embedding: &Embedding<'_>) -> MemoryResult<()> {
    if embedding.vector.is_empty() {
        return Err(MemoryError::EmptyVector);
    }
    Ok(())
}

/// Whether vectors of `given` can join what is stored: yes when nothing is stored yet.
fn admit(stored: Option<&MemorySpace>, count: usize, given: &MemorySpace) -> MemoryResult<()> {
    match stored {
        Some(stored) if count > 0 && stored != given => Err(MemoryError::OtherSpace {
            stored: stored.clone(),
            given: given.clone(),
        }),
        _ => Ok(()),
    }
}

/// The memories of a client that has no graph.
#[derive(Debug, Default)]
pub(crate) struct Shelf {
    space: Option<MemorySpace>,
    entries: Vec<(Memory, Vec<f32>)>,
}

impl Shelf {
    fn put(&mut self, text: &str, embedding: &Embedding<'_>) -> MemoryResult<Memory> {
        let space = embedding.space();
        admit(self.space.as_ref(), self.entries.len(), &space)?;
        self.space = Some(space);

        let id = memory_id(text);
        if let Some((memory, vector)) = self.entries.iter_mut().find(|(m, _)| m.id == id) {
            *vector = embedding.vector.to_vec();
            return Ok(memory.clone());
        }
        let memory = Memory {
            id,
            text: text.to_string(),
            created_at: Utc::now(),
        };
        self.entries
            .push((memory.clone(), embedding.vector.to_vec()));
        Ok(memory)
    }

    fn nearest(
        &self,
        embedding: &Embedding<'_>,
        limit: usize,
        min_similarity: f64,
    ) -> MemoryResult<Vec<Recalled>> {
        admit(self.space.as_ref(), self.entries.len(), &embedding.space())?;

        let mut found: Vec<Recalled> = self
            .entries
            .iter()
            .map(|(memory, vector)| Recalled {
                memory: memory.clone(),
                similarity: cosine(embedding.vector, vector),
            })
            .filter(|recalled| recalled.similarity >= min_similarity)
            .collect();
        found.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
        found.truncate(limit);
        Ok(found)
    }

    fn newest(&self, limit: usize) -> Vec<Memory> {
        self.entries
            .iter()
            .rev()
            .take(limit)
            .map(|(memory, _)| memory.clone())
            .collect()
    }

    fn remove(&mut self, id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(memory, _)| memory.id != id);
        self.entries.len() < before
    }

    fn inventory(&self) -> MemoryInventory {
        MemoryInventory {
            space: self.space.clone().filter(|_| !self.entries.is_empty()),
            count: self.entries.len(),
        }
    }

    fn replace(&mut self, space: MemorySpace, vectors: Vec<(String, Vec<f32>)>) {
        for (id, vector) in vectors {
            if let Some((_, stored)) = self.entries.iter_mut().find(|(m, _)| m.id == id) {
                *stored = vector;
            }
        }
        self.space = Some(space);
    }
}

impl PandoraClient {
    /// Keeps `text`. The same text told twice is one memory.
    pub async fn remember(&self, text: &str, embedding: Embedding<'_>) -> MemoryResult<Memory> {
        let text = text.trim();
        if text.is_empty() {
            return Err(MemoryError::EmptyText);
        }
        checked(&embedding)?;

        match &self.backend {
            PandoraBackend::Neo4j(graph) => graph_remember(graph, text, &embedding).await,
            PandoraBackend::Mock => self.shelf.lock().await.put(text, &embedding),
        }
    }

    /// The memories closest in meaning to `embedding`, closest first, leaving out those
    /// below `min_similarity`.
    pub async fn recall(
        &self,
        embedding: Embedding<'_>,
        limit: usize,
        min_similarity: f64,
    ) -> MemoryResult<Vec<Recalled>> {
        checked(&embedding)?;
        if limit == 0 {
            return Ok(Vec::new());
        }

        match &self.backend {
            PandoraBackend::Neo4j(graph) => {
                graph_recall(graph, &embedding, limit, min_similarity).await
            },
            PandoraBackend::Mock => {
                self.shelf
                    .lock()
                    .await
                    .nearest(&embedding, limit, min_similarity)
            },
        }
    }

    /// The stored memories, newest first.
    pub async fn memories(&self, limit: usize) -> MemoryResult<Vec<Memory>> {
        match &self.backend {
            PandoraBackend::Neo4j(graph) => graph_memories(graph, limit).await,
            PandoraBackend::Mock => Ok(self.shelf.lock().await.newest(limit)),
        }
    }

    /// Removes one memory. `false` when there is none with that id.
    pub async fn forget(&self, id: &str) -> MemoryResult<bool> {
        match &self.backend {
            PandoraBackend::Neo4j(graph) => graph_forget(graph, id).await,
            PandoraBackend::Mock => Ok(self.shelf.lock().await.remove(id)),
        }
    }

    /// How many memories are stored, and with which model's vectors.
    pub async fn memory_inventory(&self) -> MemoryResult<MemoryInventory> {
        match &self.backend {
            PandoraBackend::Neo4j(graph) => graph_inventory(graph).await,
            PandoraBackend::Mock => Ok(self.shelf.lock().await.inventory()),
        }
    }

    /// Replaces the vector of every memory, to move them to another embedding model.
    /// `vectors` must hold one vector of `space` for each stored memory.
    pub async fn reembed_memories(
        &self,
        space: MemorySpace,
        vectors: Vec<(String, Vec<f32>)>,
    ) -> MemoryResult<usize> {
        if space.dimensions == 0 {
            return Err(MemoryError::EmptyVector);
        }
        let stored: std::collections::HashSet<String> = self
            .memories(usize::MAX)
            .await?
            .into_iter()
            .map(|memory| memory.id)
            .collect();
        let given: std::collections::HashSet<&str> = vectors
            .iter()
            .filter(|(id, vector)| vector.len() == space.dimensions && stored.contains(id))
            .map(|(id, _)| id.as_str())
            .collect();
        let count = stored.len();
        if given.len() != count || vectors.len() != count {
            return Err(MemoryError::Incomplete {
                count,
                given: given.len(),
            });
        }

        match &self.backend {
            PandoraBackend::Neo4j(graph) => graph_reembed(graph, &space, vectors).await?,
            PandoraBackend::Mock => self.shelf.lock().await.replace(space, vectors),
        }
        Ok(count)
    }
}

fn as_floats(vector: &[f32]) -> Vec<f64> {
    vector.iter().copied().map(f64::from).collect()
}

fn memory_of(row: &neo4rs::Row) -> MemoryResult<Memory> {
    // Milliseconds: memories told in the same second still have an order.
    let created_millis = row.get::<i64>("created_at").unwrap_or(0);
    Ok(Memory {
        id: row.get::<String>("id").map_err(store)?,
        text: row.get::<String>("text").map_err(store)?,
        created_at: Utc
            .timestamp_millis_opt(created_millis)
            .single()
            .unwrap_or_default(),
    })
}

async fn graph_inventory(graph: &Graph) -> MemoryResult<MemoryInventory> {
    let query = Query::new(
        "OPTIONAL MATCH (s:Metadata {id: $id}) \
         WITH s \
         OPTIONAL MATCH (m:Memory) \
         RETURN s.model AS model, s.dimensions AS dimensions, count(m) AS count"
            .to_string(),
    )
    .param("id", SPACE_ID);

    let mut rows = graph.execute(query).await.map_err(store)?;
    let Some(row) = rows.next().await.map_err(store)? else {
        return Ok(MemoryInventory {
            space: None,
            count: 0,
        });
    };

    let count = row.get::<i64>("count").unwrap_or(0).max(0) as usize;
    let space = match (row.get::<String>("model"), row.get::<i64>("dimensions")) {
        (Ok(model), Ok(dimensions)) if count > 0 && dimensions > 0 => Some(MemorySpace {
            model,
            dimensions: dimensions as usize,
        }),
        _ => None,
    };
    Ok(MemoryInventory { space, count })
}

/// Makes the index hold vectors of `space`. Only called when no memory is stored or
/// when every vector is about to be replaced.
async fn graph_open_space(graph: &Graph, space: &MemorySpace) -> MemoryResult<()> {
    // The size of the vectors is part of the index and cannot be a query parameter.
    let statements = [
        "CREATE CONSTRAINT memory_id IF NOT EXISTS FOR (m:Memory) REQUIRE m.id IS UNIQUE"
            .to_string(),
        format!("DROP INDEX {INDEX} IF EXISTS"),
        format!(
            "CREATE VECTOR INDEX {INDEX} IF NOT EXISTS FOR (m:Memory) ON (m.embedding) \
             OPTIONS {{indexConfig: {{`vector.dimensions`: {}, \
             `vector.similarity_function`: 'cosine'}}}}",
            space.dimensions
        ),
        format!("CALL db.awaitIndexes({INDEX_WAIT_SECS})"),
    ];
    for statement in statements {
        graph.run(Query::new(statement)).await.map_err(store)?;
    }

    let query = Query::new(
        "MERGE (s:Metadata {id: $id}) \
         SET s.kind = 'memory_space', s.model = $model, s.dimensions = $dimensions"
            .to_string(),
    )
    .param("id", SPACE_ID)
    .param("model", space.model.clone())
    .param("dimensions", space.dimensions as i64);
    graph.run(query).await.map_err(store)
}

async fn graph_remember(
    graph: &Graph,
    text: &str,
    embedding: &Embedding<'_>,
) -> MemoryResult<Memory> {
    let inventory = graph_inventory(graph).await?;
    let space = embedding.space();
    admit(inventory.space.as_ref(), inventory.count, &space)?;
    if inventory.space.as_ref() != Some(&space) {
        graph_open_space(graph, &space).await?;
    }

    let query = Query::new(
        "MERGE (m:Memory {id: $id}) \
         ON CREATE SET m.created_at = $now, m.text = $text \
         SET m.embedding = $embedding \
         RETURN m.id AS id, m.text AS text, m.created_at AS created_at"
            .to_string(),
    )
    .param("id", memory_id(text))
    .param("now", Utc::now().timestamp_millis())
    .param("text", text)
    .param("embedding", as_floats(embedding.vector));

    let mut rows = graph.execute(query).await.map_err(store)?;
    let row = rows
        .next()
        .await
        .map_err(store)?
        .ok_or_else(|| store("the memory was not written"))?;
    memory_of(&row)
}

async fn graph_recall(
    graph: &Graph,
    embedding: &Embedding<'_>,
    limit: usize,
    min_similarity: f64,
) -> MemoryResult<Vec<Recalled>> {
    let inventory = graph_inventory(graph).await?;
    if inventory.count == 0 {
        return Ok(Vec::new());
    }
    admit(
        inventory.space.as_ref(),
        inventory.count,
        &embedding.space(),
    )?;

    let query = Query::new(format!(
        "CALL db.index.vector.queryNodes('{INDEX}', $limit, $vector) YIELD node, score \
         RETURN node.id AS id, node.text AS text, node.created_at AS created_at, score \
         ORDER BY score DESC"
    ))
    .param("limit", limit as i64)
    .param("vector", as_floats(embedding.vector));

    let mut rows = graph.execute(query).await.map_err(store)?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().await.map_err(store)? {
        // The index reports cosine similarity moved into 0..1.
        let similarity = 2.0 * row.get::<f64>("score").map_err(store)? - 1.0;
        if similarity >= min_similarity {
            found.push(Recalled {
                memory: memory_of(&row)?,
                similarity,
            });
        }
    }
    Ok(found)
}

async fn graph_memories(graph: &Graph, limit: usize) -> MemoryResult<Vec<Memory>> {
    let query = Query::new(
        "MATCH (m:Memory) \
         RETURN m.id AS id, m.text AS text, m.created_at AS created_at \
         ORDER BY m.created_at DESC, m.id LIMIT $limit"
            .to_string(),
    )
    .param("limit", i64::try_from(limit).unwrap_or(i64::MAX));

    let mut rows = graph.execute(query).await.map_err(store)?;
    let mut memories = Vec::new();
    while let Some(row) = rows.next().await.map_err(store)? {
        memories.push(memory_of(&row)?);
    }
    Ok(memories)
}

async fn graph_forget(graph: &Graph, id: &str) -> MemoryResult<bool> {
    let query = Query::new(
        "MATCH (m:Memory {id: $id}) DETACH DELETE m RETURN count(*) AS removed".to_string(),
    )
    .param("id", id);

    let mut rows = graph.execute(query).await.map_err(store)?;
    let removed = match rows.next().await.map_err(store)? {
        Some(row) => row.get::<i64>("removed").unwrap_or(0),
        None => 0,
    };
    Ok(removed > 0)
}

async fn graph_reembed(
    graph: &Graph,
    space: &MemorySpace,
    vectors: Vec<(String, Vec<f32>)>,
) -> MemoryResult<()> {
    // The old index refuses vectors of another size, so it goes first.
    graph
        .run(Query::new(format!("DROP INDEX {INDEX} IF EXISTS")))
        .await
        .map_err(store)?;
    for (id, vector) in &vectors {
        let query =
            Query::new("MATCH (m:Memory {id: $id}) SET m.embedding = $embedding".to_string())
                .param("id", id.as_str())
                .param("embedding", as_floats(vector));
        graph.run(query).await.map_err(store)?;
    }
    graph_open_space(graph, space).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pandora_client::Neo4jConfig;

    const MODEL: &str = "test-embedder";

    fn of(vector: &[f32]) -> Embedding<'_> {
        Embedding {
            model: MODEL,
            vector,
        }
    }

    async fn pandora() -> PandoraClient {
        PandoraClient::with_config(Neo4jConfig {
            uri: "bolt://127.0.0.1:1".to_string(),
            ..Neo4jConfig::default()
        })
        .await
        .expect("a client without a graph")
    }

    #[tokio::test]
    async fn test_recall_returns_the_closest_memories_first() {
        let pandora = pandora().await;
        pandora
            .remember("the door", of(&[1.0, 0.0, 0.0]))
            .await
            .unwrap();
        pandora
            .remember("the dog", of(&[0.0, 1.0, 0.0]))
            .await
            .unwrap();
        pandora
            .remember("the car", of(&[0.0, 0.0, 1.0]))
            .await
            .unwrap();

        let found = pandora.recall(of(&[0.9, 0.4, 0.0]), 2, 0.0).await.unwrap();

        let texts: Vec<&str> = found.iter().map(|r| r.memory.text.as_str()).collect();
        assert_eq!(texts, ["the door", "the dog"]);
        assert!(found[0].similarity > found[1].similarity);
        assert!((found[0].similarity - 0.9138).abs() < 0.001, "{found:?}");
    }

    #[tokio::test]
    async fn test_recall_leaves_out_what_is_not_close_enough() {
        let pandora = pandora().await;
        pandora.remember("the door", of(&[1.0, 0.0])).await.unwrap();
        pandora.remember("the dog", of(&[0.0, 1.0])).await.unwrap();

        let found = pandora.recall(of(&[1.0, 0.1]), 5, 0.5).await.unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].memory.text, "the door");
        assert_eq!(pandora.recall(of(&[1.0, 0.1]), 0, 0.0).await.unwrap(), []);
    }

    #[tokio::test]
    async fn test_recall_with_nothing_stored_finds_nothing() {
        let found = pandora().await.recall(of(&[1.0, 0.0]), 5, 0.0).await;

        assert_eq!(found.unwrap(), []);
    }

    #[tokio::test]
    async fn test_the_same_text_is_one_memory() {
        let pandora = pandora().await;
        let first = pandora
            .remember("the door is 5829", of(&[1.0, 0.0]))
            .await
            .unwrap();
        let again = pandora
            .remember("  the  door is\n5829 ", of(&[0.0, 1.0]))
            .await
            .unwrap();

        assert_eq!(first.id, again.id);
        assert_eq!(
            again.text, "the door is 5829",
            "the text first told is kept"
        );
        assert_eq!(pandora.memory_inventory().await.unwrap().count, 1);
        // The later vector is the one compared.
        let found = pandora.recall(of(&[0.0, 1.0]), 1, 0.9).await.unwrap();
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn test_ids_depend_on_the_words_alone() {
        assert_eq!(memory_id("a b"), memory_id(" a\tb\n"));
        assert_ne!(memory_id("a b"), memory_id("ab"));
        assert_ne!(memory_id("a b"), memory_id("b a"));
        // Fixed values: an id must not change with the platform or the compiler.
        assert_eq!(memory_id("a b"), "mem:c149d782aaf95676");
        assert_eq!(memory_id("o código é 5829"), "mem:34b82c69b5432afc");
    }

    #[tokio::test]
    async fn test_empty_texts_and_vectors_are_refused() {
        let pandora = pandora().await;

        let blank = pandora.remember(" \n", of(&[1.0])).await.unwrap_err();
        let no_vector = pandora.remember("text", of(&[])).await.unwrap_err();
        let no_question = pandora.recall(of(&[]), 3, 0.0).await.unwrap_err();

        assert!(matches!(blank, MemoryError::EmptyText));
        assert!(matches!(no_vector, MemoryError::EmptyVector));
        assert!(matches!(no_question, MemoryError::EmptyVector));
        assert_eq!(pandora.memory_inventory().await.unwrap().count, 0);
    }

    #[tokio::test]
    async fn test_vectors_of_another_model_are_refused() {
        let pandora = pandora().await;
        pandora.remember("the door", of(&[1.0, 0.0])).await.unwrap();
        let other_model = Embedding {
            model: "another-embedder",
            vector: &[1.0, 0.0],
        };

        let stored = pandora.remember("the dog", other_model).await.unwrap_err();
        let asked = pandora.recall(other_model, 3, 0.0).await.unwrap_err();
        let other_size = pandora
            .recall(of(&[1.0, 0.0, 0.0]), 3, 0.0)
            .await
            .unwrap_err();

        assert_eq!(
            stored.to_string(),
            "the memories were stored with test-embedder (2 dimensions) and cannot be \
             compared with another-embedder (2 dimensions)"
        );
        assert!(matches!(asked, MemoryError::OtherSpace { .. }));
        assert!(matches!(other_size, MemoryError::OtherSpace { .. }));
        assert_eq!(pandora.memory_inventory().await.unwrap().count, 1);
    }

    #[tokio::test]
    async fn test_an_empty_store_takes_any_model() {
        let pandora = pandora().await;
        let first = pandora.remember("the door", of(&[1.0, 0.0])).await.unwrap();
        assert!(pandora.forget(&first.id).await.unwrap());
        let other_model = Embedding {
            model: "another-embedder",
            vector: &[1.0, 0.0, 0.0],
        };

        pandora.remember("the dog", other_model).await.unwrap();

        let inventory = pandora.memory_inventory().await.unwrap();
        assert_eq!(inventory.count, 1);
        assert_eq!(
            inventory.space,
            Some(MemorySpace {
                model: "another-embedder".to_string(),
                dimensions: 3
            })
        );
    }

    #[tokio::test]
    async fn test_forgetting_removes_one_memory() {
        let pandora = pandora().await;
        let door = pandora.remember("the door", of(&[1.0, 0.0])).await.unwrap();
        pandora.remember("the dog", of(&[0.0, 1.0])).await.unwrap();

        assert!(pandora.forget(&door.id).await.unwrap());
        assert!(!pandora.forget(&door.id).await.unwrap());

        let left = pandora.memories(10).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].text, "the dog");
        assert_eq!(pandora.recall(of(&[1.0, 0.0]), 5, 0.5).await.unwrap(), []);
    }

    #[tokio::test]
    async fn test_memories_are_listed_newest_first() {
        let pandora = pandora().await;
        for text in ["first", "second", "third"] {
            pandora.remember(text, of(&[1.0])).await.unwrap();
        }

        let listed = pandora.memories(2).await.unwrap();

        let texts: Vec<&str> = listed.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["third", "second"]);
    }

    #[tokio::test]
    async fn test_reembedding_moves_every_memory_to_another_model() {
        let pandora = pandora().await;
        let door = pandora.remember("the door", of(&[1.0, 0.0])).await.unwrap();
        let dog = pandora.remember("the dog", of(&[0.0, 1.0])).await.unwrap();
        let space = MemorySpace {
            model: "another-embedder".to_string(),
            dimensions: 3,
        };
        let question = Embedding {
            model: "another-embedder",
            vector: &[0.0, 0.0, 1.0],
        };

        let moved = pandora
            .reembed_memories(
                space.clone(),
                vec![
                    (door.id.clone(), vec![1.0, 0.0, 0.0]),
                    (dog.id.clone(), vec![0.0, 0.0, 1.0]),
                ],
            )
            .await
            .unwrap();

        assert_eq!(moved, 2);
        assert_eq!(pandora.memory_inventory().await.unwrap().space, Some(space));
        let found = pandora.recall(question, 1, 0.5).await.unwrap();
        assert_eq!(found[0].memory.text, "the dog");
        assert!(pandora.recall(of(&[1.0, 0.0]), 1, 0.0).await.is_err());
    }

    #[tokio::test]
    async fn test_reembedding_needs_a_vector_for_every_memory() {
        let pandora = pandora().await;
        let door = pandora.remember("the door", of(&[1.0, 0.0])).await.unwrap();
        pandora.remember("the dog", of(&[0.0, 1.0])).await.unwrap();
        let door_id = door.id.clone();
        let space = MemorySpace {
            model: "another-embedder".to_string(),
            dimensions: 3,
        };

        let one_missing = pandora
            .reembed_memories(space.clone(), vec![(door.id.clone(), vec![1.0, 0.0, 0.0])])
            .await
            .unwrap_err();
        let wrong_size = pandora
            .reembed_memories(
                space,
                vec![
                    (door.id, vec![1.0, 0.0, 0.0]),
                    ("mem:x".to_string(), vec![1.0]),
                ],
            )
            .await
            .unwrap_err();

        assert!(matches!(
            one_missing,
            MemoryError::Incomplete { count: 2, given: 1 }
        ));
        assert!(matches!(
            wrong_size,
            MemoryError::Incomplete { count: 2, given: 1 }
        ));
        let twice = pandora
            .reembed_memories(
                MemorySpace {
                    model: "another-embedder".to_string(),
                    dimensions: 3,
                },
                vec![
                    (door_id.clone(), vec![1.0, 0.0, 0.0]),
                    (door_id, vec![0.0, 1.0, 0.0]),
                ],
            )
            .await
            .unwrap_err();
        assert!(matches!(
            twice,
            MemoryError::Incomplete { count: 2, given: 1 }
        ));
        // Nothing moved: the old model still finds its memories.
        assert_eq!(
            pandora.recall(of(&[1.0, 0.0]), 1, 0.9).await.unwrap().len(),
            1
        );
    }

    #[test]
    fn test_cosine_of_vectors() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-9);
        assert!((cosine(&[1.0, 0.0], &[-2.0, 0.0]) + 1.0).abs() < 1e-9);
        assert!((cosine(&[3.0, 4.0], &[30.0, 40.0]) - 1.0).abs() < 1e-9);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    }
}
