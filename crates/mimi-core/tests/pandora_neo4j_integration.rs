//! Requires Neo4j from docker compose and applied schema.
//!
//! Run: `docker compose up -d neo4j && ./scripts/neo4j-apply-schema.sh`
//! Then: `cargo test -p mimi-core --test pandora_neo4j_integration -- --ignored`

use std::time::{Duration, Instant};

use mimi_core::state_machine::MimiState;
use mimi_core::{
    checkpoint_mimi_state, restore_mimi_state, ContextRelation, Embedding, MemoryError,
    MemorySpace, MimiCheckpoint, Neo4jConfig, PandoraClient, StateManager,
};

#[tokio::test]
#[ignore = "requires running Neo4j at NEO4J_URI"]
async fn neo4j_touch_and_hot_contexts_roundtrip() {
    let client = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");

    assert!(
        client.is_neo4j_connected(),
        "expected live Neo4j; set NEO4J_URI/USER/PASSWORD"
    );

    let id = format!("ctx:it-{}", uuid::Uuid::new_v4());
    client
        .touch_context(&id, Some("integration test"))
        .await
        .expect("touch");

    let loaded = client.get_context(&id).await.expect("get");
    assert!(loaded.is_some(), "touched context should be retrievable");

    let flushed = client.flush_heatmap().await.expect("flush");
    assert!(flushed >= 1);
}

#[tokio::test]
#[ignore = "requires running Neo4j at NEO4J_URI"]
async fn neo4j_bfs_from_system_bootstrap() {
    let client = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");

    assert!(client.is_neo4j_connected());

    let expanded = client
        .expand_context_bfs("ctx:system-bootstrap", 2, 20)
        .await
        .expect("bfs");

    assert!(
        expanded
            .iter()
            .any(|n| n.id == "skill:echo" || n.id == "res:docs-quickstart"),
        "expected seed graph neighbors, got {:?}",
        expanded
    );
}

#[tokio::test]
#[ignore = "requires running Neo4j at NEO4J_URI"]
async fn neo4j_store_and_link_contexts() {
    let client = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");
    assert!(client.is_neo4j_connected());

    let a = format!("ctx:store-a-{}", uuid::Uuid::new_v4());
    let b = format!("ctx:store-b-{}", uuid::Uuid::new_v4());
    client.store_context(&a, Some("A")).await.expect("store a");
    client.store_context(&b, Some("B")).await.expect("store b");
    client
        .link_contexts(&a, &b, ContextRelation::References)
        .await
        .expect("link");

    let expanded = client.expand_context_bfs(&a, 1, 10).await.expect("bfs");
    assert!(expanded.iter().any(|n| n.id == b));
}

#[tokio::test]
#[ignore = "requires running Neo4j at NEO4J_URI"]
async fn acceptance_neo4j_touch_latency_under_50ms() {
    let client = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");
    assert!(client.is_neo4j_connected());

    let id = format!("ctx:lat-{}", uuid::Uuid::new_v4());
    for _ in 0..3 {
        client
            .touch_context(&id, Some("warmup"))
            .await
            .expect("warmup");
    }

    let mut samples = Vec::new();
    for i in 0..10 {
        let tid = format!("{}-{}", id, i);
        let start = Instant::now();
        client
            .touch_context(&tid, Some("latency"))
            .await
            .expect("touch");
        samples.push(start.elapsed());
    }

    samples.sort();
    let median = samples[samples.len() / 2];
    assert!(
        median < Duration::from_millis(50),
        "median touch latency {:?} exceeds 50ms (samples {:?})",
        median,
        samples
    );
}

#[tokio::test]
#[ignore = "requires running Neo4j at NEO4J_URI"]
async fn acceptance_mimi_checkpoint_neo4j_roundtrip() {
    let client = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");
    assert!(client.is_neo4j_connected());

    let state = StateManager::new();
    state.transition_to(MimiState::Listening).unwrap();
    state.transition_to(MimiState::Processing).unwrap();
    checkpoint_mimi_state(&client, &state).await.expect("save");

    let loaded: Option<MimiCheckpoint> = client.load_mimi_checkpoint().await.expect("load");
    assert!(loaded.is_some());
    assert_eq!(loaded.unwrap().state, "Processing");

    let restored = StateManager::new();
    assert!(restore_mimi_state(&client, &restored).await.expect("apply"));
    assert_eq!(restored.current_state(), MimiState::Processing);
}

/// The whole life of a memory in the graph. It needs a Neo4j without memories and does
/// not delete what it finds: against a store in use it stops before it writes.
#[tokio::test]
#[ignore = "requires running Neo4j at NEO4J_URI, with no memories stored"]
async fn neo4j_memories_are_stored_recalled_moved_and_forgotten() {
    const MODEL: &str = "it-embedder";
    fn of(vector: &[f32]) -> Embedding<'_> {
        Embedding {
            model: MODEL,
            vector,
        }
    }

    let client = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");
    assert!(client.is_neo4j_connected());
    let before = client.memory_inventory().await.expect("inventory");
    assert_eq!(
        before.count, 0,
        "this test needs a Neo4j without memories; it deletes none that it did not write"
    );

    let door = client
        .remember("the door code is 5829", of(&[1.0, 0.0, 0.0]))
        .await
        .expect("remember");
    let dog = client
        .remember("the dog is called Faísca", of(&[0.0, 1.0, 0.0]))
        .await
        .expect("remember");
    let again = client
        .remember("the door  code is 5829", of(&[1.0, 0.0, 0.0]))
        .await
        .expect("remember again");
    assert_eq!(again.id, door.id);
    assert_eq!(again.created_at, door.created_at);

    // Found at once, closest first, with the cosine similarity itself.
    let found = client
        .recall(of(&[0.9, 0.4, 0.0]), 5, 0.0)
        .await
        .expect("recall");
    let texts: Vec<&str> = found.iter().map(|r| r.memory.text.as_str()).collect();
    assert_eq!(texts, ["the door code is 5829", "the dog is called Faísca"]);
    assert!((found[0].similarity - 0.9138).abs() < 0.001, "{found:?}");
    assert!((found[1].similarity - 0.4061).abs() < 0.001, "{found:?}");
    assert_eq!(
        client
            .recall(of(&[0.9, 0.4, 0.0]), 5, 0.5)
            .await
            .unwrap()
            .len(),
        1
    );

    // A second client, as another process would be, sees the same memories.
    let other = PandoraClient::with_config(Neo4jConfig::from_env())
        .await
        .expect("client");
    let inventory = other.memory_inventory().await.expect("inventory");
    assert_eq!(inventory.count, 2);
    assert_eq!(
        inventory.space,
        Some(MemorySpace {
            model: MODEL.to_string(),
            dimensions: 3
        })
    );
    let listed = other.memories(10).await.expect("list");
    let texts: Vec<&str> = listed.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        texts,
        ["the dog is called Faísca", "the door code is 5829"],
        "newest first, also within one second"
    );

    // Vectors of another model or size are refused, in both directions.
    let other_model = Embedding {
        model: "another-embedder",
        vector: &[1.0, 0.0, 0.0],
    };
    assert!(matches!(
        other.recall(other_model, 3, 0.0).await,
        Err(MemoryError::OtherSpace { .. })
    ));
    assert!(matches!(
        other.remember("the car", of(&[1.0, 0.0])).await,
        Err(MemoryError::OtherSpace { .. })
    ));

    // Moving to a model with vectors of another size.
    let wider = MemorySpace {
        model: "another-embedder".to_string(),
        dimensions: 4,
    };
    let moved = client
        .reembed_memories(
            wider.clone(),
            vec![
                (door.id.clone(), vec![1.0, 0.0, 0.0, 0.0]),
                (dog.id.clone(), vec![0.0, 0.0, 0.0, 1.0]),
            ],
        )
        .await
        .expect("reembed");
    assert_eq!(moved, 2);
    assert_eq!(client.memory_inventory().await.unwrap().space, Some(wider));
    let found = client
        .recall(
            Embedding {
                model: "another-embedder",
                vector: &[0.0, 0.0, 0.1, 1.0],
            },
            1,
            0.5,
        )
        .await
        .expect("recall after the move");
    assert_eq!(found[0].memory.id, dog.id);

    assert!(client.forget(&door.id).await.expect("forget"));
    assert!(!client.forget(&door.id).await.expect("forget twice"));
    assert!(client.forget(&dog.id).await.expect("forget"));
    assert_eq!(client.memory_inventory().await.unwrap().count, 0);

    // With nothing left the store takes any model again.
    let fresh = client
        .remember("a new start", of(&[0.0, 1.0]))
        .await
        .expect("remember in an empty store");
    assert_eq!(
        client.recall(of(&[0.0, 1.0]), 1, 0.9).await.unwrap().len(),
        1
    );
    assert!(client.forget(&fresh.id).await.unwrap());
}
