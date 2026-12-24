//! `mimi memory`: what was told to be remembered, kept in Neo4j.

use mimi_core::{Memory, PandoraClient, Recalled};
use serde_json::{json, Value};

use crate::cli::commands::MemorySubcommand;
use crate::cli::error::{CliError, CliResult, EXIT_SUCCESS};
use crate::cli::{CommandHandler, OutputFormat};
use crate::memory::{AdapterEmbedder, Embedder, LongTermMemory, MemoryFailure};

/// `search` ranks every memory: it is asked what is closest, whatever the distance.
const ANY_SIMILARITY: f64 = -1.0;

/// What a command found, to be printed in the output format.
struct Report {
    /// What a person reads, one line per entry.
    lines: Vec<String>,
    /// The same as a document.
    document: Value,
}

pub(crate) async fn run(handler: &CommandHandler, command: MemorySubcommand) -> CliResult<i32> {
    let adapters = handler.adapter_chain()?;
    let pandora = PandoraClient::new()
        .await
        .map_err(|error| CliError::ExecutionError(error.to_string()))?;
    // Without the graph the memories would end with this process.
    if !pandora.is_neo4j_connected() {
        return Err(MemoryFailure::NoGraph(pandora.neo4j_uri().to_string()).into());
    }
    // Listing and forgetting compare nothing, so they work without an embedding model.
    let embedder = || AdapterEmbedder::from_chain(&adapters).ok_or(MemoryFailure::NoEmbedder);

    let report = match command {
        MemorySubcommand::Add { text } => {
            let embedder = embedder()?;
            remembered(
                LongTermMemory::new(&pandora, &embedder)
                    .remember(&text)
                    .await?,
            )
        },
        MemorySubcommand::Search { question, limit } => {
            let embedder = embedder()?;
            let memory = LongTermMemory::new(&pandora, &embedder);
            found(memory.recall(&question, limit, ANY_SIMILARITY).await?)
        },
        MemorySubcommand::Reembed => {
            let embedder = embedder()?;
            let count = LongTermMemory::new(&pandora, &embedder).reembed().await?;
            moved(count, embedder.model())
        },
        MemorySubcommand::List { limit } => {
            listed(pandora.memories(limit).await.map_err(MemoryFailure::from)?)
        },
        MemorySubcommand::Forget { id } => {
            let removed = pandora.forget(&id).await.map_err(MemoryFailure::from)?;
            forgotten(&id, removed)?
        },
    };

    print(handler.output(), &report)?;
    Ok(EXIT_SUCCESS)
}

fn day(memory: &Memory) -> String {
    memory.created_at.format("%Y-%m-%d").to_string()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn remembered(memory: Memory) -> Report {
    Report {
        lines: vec![format!("Remembered ({}).", memory.id)],
        document: json!(memory),
    }
}

fn found(recalled: Vec<Recalled>) -> Report {
    let lines = match recalled.as_slice() {
        [] => vec!["Nothing is remembered yet.".to_string()],
        recalled => recalled
            .iter()
            .map(|found| {
                format!(
                    "{:.2}  {}  {}",
                    found.similarity,
                    found.memory.id,
                    one_line(&found.memory.text)
                )
            })
            .collect(),
    };
    Report {
        lines,
        document: json!(recalled),
    }
}

fn listed(memories: Vec<Memory>) -> Report {
    let lines = match memories.as_slice() {
        [] => vec!["Nothing is remembered yet.".to_string()],
        memories => memories
            .iter()
            .map(|memory| format!("{}  {}  {}", memory.id, day(memory), one_line(&memory.text)))
            .collect(),
    };
    Report {
        lines,
        document: json!(memories),
    }
}

fn forgotten(id: &str, removed: bool) -> CliResult<Report> {
    if !removed {
        return Err(CliError::NotFound(format!(
            "no memory has the id {id}; `mimi memory list` shows them"
        )));
    }
    Ok(Report {
        lines: vec!["Forgotten.".to_string()],
        document: json!({ "forgotten": id }),
    })
}

fn moved(count: usize, model: &str) -> Report {
    let lines = match count {
        0 => vec!["Nothing is remembered yet.".to_string()],
        1 => vec![format!("1 memory embedded again with {model}.")],
        count => vec![format!("{count} memories embedded again with {model}.")],
    };
    Report {
        lines,
        document: json!({ "reembedded": count, "model": model }),
    }
}

fn print(output: OutputFormat, report: &Report) -> CliResult<()> {
    let text = match output {
        OutputFormat::Text => report.lines.join("\n"),
        // A JSON document is a YAML document as well.
        OutputFormat::Json | OutputFormat::Yaml => serde_json::to_string_pretty(&report.document)
            .map_err(|error| {
            CliError::UnknownError(format!("failed to encode the output: {error}"))
        })?,
    };
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn memory(id: &str, text: &str) -> Memory {
        Memory {
            id: id.to_string(),
            text: text.to_string(),
            created_at: chrono::Utc
                .with_ymd_and_hms(2026, 12, 24, 9, 30, 0)
                .unwrap(),
        }
    }

    #[test]
    fn test_memories_are_listed_one_per_line_with_their_id_and_day() {
        let report = listed(vec![
            memory("mem:1", "The door code\nis 5829."),
            memory("mem:2", "The dog is Faísca."),
        ]);

        assert_eq!(
            report.lines,
            [
                "mem:1  2026-12-24  The door code is 5829.",
                "mem:2  2026-12-24  The dog is Faísca.",
            ]
        );
        assert_eq!(report.document[0]["text"], "The door code\nis 5829.");
        assert_eq!(report.document[1]["id"], "mem:2");
    }

    #[test]
    fn test_what_was_found_is_shown_with_how_close_it_is() {
        let report = found(vec![Recalled {
            memory: memory("mem:1", "The door code is 5829."),
            similarity: 0.7149,
        }]);

        assert_eq!(report.lines, ["0.71  mem:1  The door code is 5829."]);
        assert_eq!(report.document[0]["similarity"], 0.7149);
        assert_eq!(report.document[0]["memory"]["id"], "mem:1");
    }

    #[test]
    fn test_an_empty_memory_says_so_and_is_an_empty_document() {
        for report in [listed(Vec::new()), found(Vec::new())] {
            assert_eq!(report.lines, ["Nothing is remembered yet."]);
            assert_eq!(report.document, json!([]));
        }
        assert_eq!(moved(0, "gemma").lines, ["Nothing is remembered yet."]);
    }

    #[test]
    fn test_forgetting_an_id_that_is_not_there_is_not_found() {
        let missing = forgotten("mem:nope", false).err().expect("an error");

        assert_eq!(missing.exit_code(), 6);
        assert!(missing.to_string().contains("mem:nope"), "{missing}");
        assert_eq!(forgotten("mem:1", true).unwrap().lines, ["Forgotten."]);
    }

    #[test]
    fn test_the_count_of_moved_memories_reads_as_a_sentence() {
        assert_eq!(
            moved(1, "gemma").lines,
            ["1 memory embedded again with gemma."]
        );
        assert_eq!(
            moved(12, "gemma").lines,
            ["12 memories embedded again with gemma."]
        );
        assert_eq!(
            moved(12, "gemma").document,
            json!({"reembedded": 12, "model": "gemma"})
        );
    }
}
