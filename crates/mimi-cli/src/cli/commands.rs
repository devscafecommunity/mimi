use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// MiMi - Multimodal Instruction Master Interface
#[derive(Parser, Debug)]
#[command(name = "mimi")]
#[command(version = "0.1.0")]
#[command(about = "Multimodal Instruction Master Interface for autonomous task execution")]
#[command(author = "MiMi Team")]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalOpts,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Global options available to all commands
#[derive(Parser, Debug)]
pub struct GlobalOpts {
    /// Increase verbosity level (-v for debug, -vv for trace)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Suppress non-essential output
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Configuration file path
    #[arg(short, long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,

    /// Log level: trace, debug, info, warn, error
    #[arg(long, global = true, value_name = "LEVEL")]
    pub log_level: Option<String>,

    /// Output format: text, json, yaml
    #[arg(long, global = true, value_name = "FORMAT", default_value = "text")]
    pub output: OutputFormat,

    /// Disable colored output
    #[arg(long, global = true)]
    pub no_color: bool,
}

/// Output formats
#[derive(ValueEnum, Clone, Debug, Copy)]
pub enum OutputFormat {
    /// Human-readable text output
    #[value(name = "text")]
    Text,
    /// JSON structured output
    #[value(name = "json")]
    Json,
    /// YAML formatted output
    #[value(name = "yaml")]
    Yaml,
}

impl std::fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OutputFormat::Text => write!(f, "text"),
            OutputFormat::Json => write!(f, "json"),
            OutputFormat::Yaml => write!(f, "yaml"),
        }
    }
}

/// Task priority levels
#[derive(ValueEnum, Clone, Debug, Copy)]
pub enum Priority {
    #[value(name = "low")]
    Low,
    #[value(name = "normal")]
    Normal,
    #[value(name = "high")]
    High,
}

impl std::fmt::Display for Priority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Priority::Low => write!(f, "low"),
            Priority::Normal => write!(f, "normal"),
            Priority::High => write!(f, "high"),
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Execute a task or skill
    Exec {
        /// Task description or command
        #[arg(value_name = "TASK")]
        task: String,

        /// Task priority
        #[arg(short, long, default_value = "normal")]
        priority: Priority,

        /// Task timeout in seconds
        #[arg(short, long, default_value = "300")]
        timeout: u32,

        /// Run asynchronously (return task ID)
        #[arg(long)]
        r#async: bool,

        /// Follow async task completion
        #[arg(long)]
        follow: bool,

        /// Save result to file
        #[arg(long)]
        save_result: Option<PathBuf>,

        /// Output format override
        #[arg(long)]
        format: Option<OutputFormat>,

        /// Preview task without executing
        #[arg(long)]
        dry_run: bool,
    },

    /// Query MiMi memory and status
    Query {
        /// Query text
        #[arg(value_name = "QUERY")]
        query: String,

        /// Filter results (jq syntax)
        #[arg(short, long)]
        filter: Option<String>,

        /// Sort results by field
        #[arg(short, long)]
        sort: Option<String>,

        /// Limit number of results
        #[arg(long, default_value = "20")]
        limit: u32,

        /// Pagination offset
        #[arg(long, default_value = "0")]
        offset: u32,

        /// Include contextual information
        #[arg(long)]
        include_context: bool,

        /// Memory type: short, long, working, all
        #[arg(long, default_value = "all")]
        memory_type: String,

        /// Results from date (ISO 8601)
        #[arg(long)]
        from: Option<String>,

        /// Results until date (ISO 8601)
        #[arg(long)]
        to: Option<String>,

        /// Print the answer while it is generated (default on a terminal; text output only)
        #[arg(long, conflicts_with = "no_stream")]
        stream: bool,

        /// Print the answer only once it is complete
        #[arg(long)]
        no_stream: bool,
    },

    /// Manage configuration
    Config {
        #[command(subcommand)]
        subcommand: ConfigSubcommand,
    },

    /// Debugging and diagnostics
    Debug {
        #[command(subcommand)]
        subcommand: DebugSubcommand,
    },

    /// What MiMi was told to remember (kept in Neo4j, found by meaning)
    Memory {
        #[command(subcommand)]
        subcommand: MemorySubcommand,
    },

    /// Addons that give MiMi tools (folders with a `module.toml`)
    Modules {
        #[command(subcommand)]
        subcommand: ModulesSubcommand,
    },

    /// Decide and act in a module's tools, turn after turn
    Play {
        #[arg(value_name = "MODULE")]
        module: String,

        /// What to try to do, said to the model every turn
        #[arg(long)]
        task: Option<String>,

        /// How many turns to play; 0 plays until stopped (Ctrl+C)
        #[arg(long, default_value = "10")]
        turns: u32,

        /// Seconds to wait between turns
        #[arg(long, default_value = "2")]
        interval_secs: u64,
    },

    /// Long-running daemon (Pandora flush + Odlaguna supervisor loop)
    Daemon,

    /// Start interactive REPL mode
    Repl {
        /// History file location
        #[arg(long)]
        history_file: Option<PathBuf>,

        /// Maximum history entries
        #[arg(long, default_value = "1000")]
        max_history: usize,

        /// Disable history persistence
        #[arg(long)]
        no_history: bool,

        /// Startup script to run
        #[arg(long)]
        startup_script: Option<PathBuf>,

        /// Complete command names with Tab (the default)
        #[arg(long, conflicts_with = "no_completion")]
        completion: bool,

        /// Do not complete command names with Tab
        #[arg(long)]
        no_completion: bool,
    },

    /// Show version information
    Version {
        /// Output in JSON format
        #[arg(long)]
        json: bool,

        /// Show short version only
        #[arg(long)]
        short: bool,

        /// Show full build details
        #[arg(long)]
        full: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ModulesSubcommand {
    /// List the modules that are installed
    List,

    /// Start a module and show the tools it has
    Tools {
        #[arg(value_name = "MODULE")]
        module: String,
    },

    /// Start a module and run one of its tools
    Call {
        #[arg(value_name = "MODULE")]
        module: String,

        #[arg(value_name = "TOOL")]
        tool: String,

        /// The arguments as a JSON object, like '{"text": "olá"}'
        #[arg(value_name = "ARGUMENTS")]
        arguments: Option<String>,
    },

    /// Let the model choose one of its tools and the arguments, and run it
    Ask {
        #[arg(value_name = "MODULE")]
        module: String,

        #[arg(value_name = "TASK")]
        task: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum MemorySubcommand {
    /// Remember a text
    Add {
        /// What to remember, as one argument
        #[arg(value_name = "TEXT")]
        text: String,
    },

    /// Show the memories closest in meaning to a question
    Search {
        #[arg(value_name = "QUESTION")]
        question: String,

        /// How many memories to show at most
        #[arg(short, long, default_value = "5")]
        limit: usize,
    },

    /// List the memories, newest first
    List {
        /// How many memories to show at most
        #[arg(short, long, default_value = "20")]
        limit: usize,
    },

    /// Forget one memory
    Forget {
        /// The id shown by `add`, `search` and `list`
        #[arg(value_name = "ID")]
        id: String,
    },

    /// Embed every memory again, after changing the embedding model
    Reembed,
}

#[derive(Subcommand, Debug)]
pub enum ConfigSubcommand {
    /// Set a configuration value
    Set {
        /// Config key (e.g., adapter.default)
        key: String,
        /// Config value
        value: String,
    },

    /// Get a configuration value
    Get {
        /// Config key
        key: String,
    },

    /// List all configuration values
    List,

    /// Reset to defaults
    Reset,

    /// Validate configuration file
    Validate,

    /// Initialize with preset profile
    Init {
        /// Profile: development, production
        profile: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum DebugSubcommand {
    /// Show system status and health
    Status,

    /// Test message bus latency
    BusLatency {
        /// Number of messages to send
        #[arg(value_name = "NUM")]
        num_messages: u32,
    },

    /// Show memory graph statistics
    MemoryStats,

    /// Test AI adapter connectivity
    AdapterTest {
        /// Adapter name: gemini, ollama
        adapter: String,
    },

    /// Trace execution flow of task
    TraceFlow {
        /// Task ID
        task_id: String,
    },

    /// CPU/memory profiling
    Profile {
        /// Duration in seconds
        duration: u32,
    },

    /// Test intent parsing
    ValidateIntent {
        /// Text to parse
        text: String,
    },

    /// Circuit breaker metrics (Pandora + AI; shared process state)
    CircuitStats,

    /// Priscilla advisory critique (T3.5 baseline; does not block execution)
    PriscillaCritique {
        /// Task intent text
        #[arg(long)]
        text: String,

        /// Estimated token budget
        #[arg(long, default_value_t = 2048)]
        tokens: u32,

        /// Optional skill id from Pandora
        #[arg(long)]
        skill_id: Option<String>,

        /// Query Pandora failure patterns (T3.6)
        #[arg(long)]
        with_patterns: bool,

        /// Failure pattern lookback window in hours
        #[arg(long, default_value_t = 72)]
        pattern_window: u32,
    },

    /// Run an isolated skill container (Ryzu + Odlaguna; Docker with `docker-supervision`)
    SkillRun {
        /// Container image (default: mimi-worker:latest)
        #[arg(long, default_value = "mimi-worker:latest")]
        image: String,

        /// Command passed to the worker entrypoint
        #[arg(long = "cmd", required = true)]
        command: Vec<String>,

        /// Deadline in seconds
        #[arg(long, default_value_t = 30)]
        timeout: u32,
    },
}
