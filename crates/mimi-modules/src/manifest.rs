//! Where modules are found and what their `module.toml` says.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::error::{ModuleError, ModuleResult};

/// The file that makes a folder a module.
pub const MANIFEST: &str = "module.toml";
/// Folders to look for modules in, instead of the usual ones.
pub const ROOTS_VAR: &str = "MIMI_MODULES_DIR";

const STARTUP_SECS: u64 = 20;
const CALL_SECS: u64 = 60;

/// Which generation of the protocol a module speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Era {
    /// Ask the module (the default).
    #[default]
    Auto,
    /// Every request says its version: protocol 2026-07-28 and later.
    Modern,
    /// An `initialize` handshake first: protocol 2025-11-25 and earlier.
    Legacy,
}

/// A module, as its manifest describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    /// The name of its folder.
    pub name: String,
    pub dir: PathBuf,
    pub description: String,
    /// The program and its arguments. It runs in the module's folder.
    pub command: Vec<String>,
    /// Variables the program is given on top of the few it inherits.
    pub env: BTreeMap<String, String>,
    pub era: Era,
    /// How long the program may take to answer the first request.
    pub startup: Duration,
    /// How long one tool call may take.
    pub call: Duration,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    description: String,
    command: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    era: Era,
    startup_timeout_secs: Option<u64>,
    call_timeout_secs: Option<u64>,
}

impl Module {
    /// Reads the module in `dir`.
    pub fn load(dir: &Path) -> ModuleResult<Self> {
        let path = dir.join(MANIFEST);
        let invalid = |reason: String| ModuleError::Manifest {
            path: path.clone(),
            reason,
        };

        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| is_name(name))
            .ok_or_else(|| {
                invalid(
                    "the folder's name is the module's name: lowercase letters, digits, `-` \
                     and `_`, starting with a letter or digit"
                        .to_string(),
                )
            })?;
        let text = std::fs::read_to_string(&path).map_err(|error| invalid(error.to_string()))?;
        let manifest: Manifest =
            toml::from_str(&text).map_err(|error| invalid(error.message().to_string()))?;
        if manifest
            .command
            .first()
            .is_none_or(|program| program.trim().is_empty())
        {
            return Err(invalid("`command` needs a program to run".to_string()));
        }
        let seconds =
            |given: Option<u64>, default| Duration::from_secs(given.unwrap_or(default).max(1));

        Ok(Module {
            name: name.to_string(),
            dir: dir.to_path_buf(),
            description: manifest.description.trim().to_string(),
            command: manifest.command,
            env: manifest.env,
            era: manifest.era,
            startup: seconds(manifest.startup_timeout_secs, STARTUP_SECS),
            call: seconds(manifest.call_timeout_secs, CALL_SECS),
        })
    }

    /// The command as one line, for messages.
    pub fn command_line(&self) -> String {
        self.command.join(" ")
    }
}

fn is_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(allowed)
}

/// The modules found in some folders, and the folders that are not valid modules.
#[derive(Debug, Default)]
pub struct Catalog {
    pub roots: Vec<PathBuf>,
    pub modules: Vec<Module>,
    /// Folders with a manifest that cannot be used, each with the reason.
    pub broken: Vec<ModuleError>,
}

impl Catalog {
    /// Reads every folder with a manifest under `roots`. An earlier root wins a name.
    pub fn load(roots: Vec<PathBuf>) -> Self {
        let mut catalog = Catalog {
            roots,
            ..Catalog::default()
        };
        for dir in catalog.roots.iter().flat_map(|root| module_dirs(root)) {
            match Module::load(&dir) {
                Ok(module) if catalog.find(&module.name).is_ok() => {
                    tracing::debug!("{} is hidden by a module of the same name", dir.display());
                },
                Ok(module) => catalog.modules.push(module),
                Err(broken) => catalog.broken.push(broken),
            }
        }
        catalog
    }

    /// The module of that name. A folder of that name whose manifest is wrong is that
    /// error, not a missing module.
    pub fn find(&self, name: &str) -> ModuleResult<&Module> {
        if let Some(module) = self.modules.iter().find(|module| module.name == name) {
            return Ok(module);
        }
        let folder = |path: &Path| path.parent().and_then(Path::file_name) == Some(name.as_ref());
        let broken = self.broken.iter().find_map(|broken| match broken {
            ModuleError::Manifest { path, reason } if folder(path) => Some(ModuleError::Manifest {
                path: path.clone(),
                reason: reason.clone(),
            }),
            _ => None,
        });
        Err(broken.unwrap_or_else(|| ModuleError::NotFound {
            name: name.to_string(),
            roots: self.roots.clone(),
        }))
    }
}

/// The folders under `root` that hold a manifest, by name.
fn module_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join(MANIFEST).is_file())
        .collect();
    dirs.sort();
    dirs
}

/// Where modules are looked for: `MIMI_MODULES_DIR` when set, else `modules/` under the
/// working directory and `~/.mimi/modules`.
pub fn search_roots() -> Vec<PathBuf> {
    search_roots_with(
        |key| std::env::var_os(key),
        std::env::current_dir().ok(),
        std::env::home_dir(),
    )
}

pub fn search_roots_with(
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
    working_dir: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Vec<PathBuf> {
    let named: Vec<PathBuf> = lookup(ROOTS_VAR)
        .map(|value| {
            std::env::split_paths(&value)
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !named.is_empty() {
        return named;
    }
    [
        working_dir.map(|dir| dir.join("modules")),
        home.map(|dir| dir.join(".mimi").join("modules")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module_in(root: &Path, name: &str, manifest: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST), manifest).unwrap();
        dir
    }

    const MINIMAL: &str = "description = \"Says things back\"\ncommand = [\"echo-server\"]\n";

    #[test]
    fn test_a_manifest_names_a_command_and_gets_the_defaults() {
        let root = tempfile::tempdir().unwrap();
        let dir = module_in(root.path(), "echo", MINIMAL);

        let module = Module::load(&dir).unwrap();

        assert_eq!(module.name, "echo");
        assert_eq!(module.description, "Says things back");
        assert_eq!(module.command, ["echo-server"]);
        assert_eq!(module.era, Era::Auto);
        assert_eq!(module.startup, Duration::from_secs(STARTUP_SECS));
        assert_eq!(module.call, Duration::from_secs(CALL_SECS));
        assert!(module.env.is_empty());
    }

    #[test]
    fn test_a_manifest_can_set_everything() {
        let root = tempfile::tempdir().unwrap();
        let dir = module_in(
            root.path(),
            "game-2",
            "description = \"Plays\"\ncommand = [\"python3\", \"server.py\", \"--fast\"]\nera = \"legacy\"\n\
             startup_timeout_secs = 90\ncall_timeout_secs = 0\n[env]\nGAME_PORT = \"9000\"\n",
        );

        let module = Module::load(&dir).unwrap();

        assert_eq!(module.command_line(), "python3 server.py --fast");
        assert_eq!(module.era, Era::Legacy);
        assert_eq!(module.startup, Duration::from_secs(90));
        assert_eq!(
            module.call,
            Duration::from_secs(1),
            "a call gets at least a second"
        );
        assert_eq!(
            module.env.get("GAME_PORT").map(String::as_str),
            Some("9000")
        );
    }

    #[test]
    fn test_what_is_wrong_with_a_manifest_is_said_with_its_path() {
        let root = tempfile::tempdir().unwrap();
        let cases = [
            ("no-command", "description = \"x\"\n", "command"),
            (
                "empty-command",
                "description = \"x\"\ncommand = []\n",
                "needs a program",
            ),
            (
                "blank-command",
                "description = \"x\"\ncommand = [\" \"]\n",
                "needs a program",
            ),
            ("no-description", "command = [\"x\"]\n", "description"),
            (
                "typo",
                "description = \"x\"\ncommand = [\"x\"]\ncomand = 1\n",
                "comand",
            ),
            (
                "bad-era",
                "description = \"x\"\ncommand = [\"x\"]\nera = \"future\"\n",
                "future",
            ),
            ("Bad Name", MINIMAL, "folder's name"),
        ];

        for (name, manifest, expected) in cases {
            let dir = module_in(root.path(), name, manifest);
            let error = Module::load(&dir).unwrap_err().to_string();
            assert!(error.contains(expected), "{name}: {error}");
            assert!(error.contains(MANIFEST), "{name}: {error}");
        }
    }

    #[test]
    fn test_the_catalog_lists_modules_by_name_and_keeps_the_broken_ones_apart() {
        let root = tempfile::tempdir().unwrap();
        module_in(root.path(), "zeta", MINIMAL);
        module_in(root.path(), "alpha", MINIMAL);
        module_in(root.path(), "broken", "command = 3\n");
        std::fs::create_dir_all(root.path().join("not-a-module")).unwrap();
        std::fs::write(root.path().join("a-file"), "x").unwrap();

        let catalog = Catalog::load(vec![root.path().to_path_buf()]);

        let names: Vec<&str> = catalog.modules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
        assert_eq!(catalog.broken.len(), 1);
        assert!(catalog.broken[0].to_string().contains("broken"));
        assert_eq!(catalog.find("zeta").unwrap().name, "zeta");
        // Asked for by name, the broken one says what is wrong with it.
        let error = catalog.find("broken").unwrap_err();
        assert!(matches!(error, ModuleError::Manifest { .. }), "{error}");
        assert!(matches!(
            catalog.find("not-a-module").unwrap_err(),
            ModuleError::NotFound { .. }
        ));
    }

    #[test]
    fn test_a_missing_module_is_said_with_the_places_searched() {
        let root = tempfile::tempdir().unwrap();
        let catalog = Catalog::load(vec![root.path().to_path_buf(), PathBuf::from("/nowhere")]);

        let error = catalog.find("mindustry").unwrap_err().to_string();

        assert!(
            error.starts_with("there is no module named `mindustry`"),
            "{error}"
        );
        assert!(error.contains("/nowhere"), "{error}");
    }

    #[test]
    fn test_the_first_root_wins_a_name() {
        let mine = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        module_in(
            mine.path(),
            "echo",
            "description = \"mine\"\ncommand = [\"a\"]\n",
        );
        module_in(
            shared.path(),
            "echo",
            "description = \"shared\"\ncommand = [\"b\"]\n",
        );
        module_in(shared.path(), "other", MINIMAL);

        let catalog = Catalog::load(vec![mine.path().to_path_buf(), shared.path().to_path_buf()]);

        assert_eq!(catalog.modules.len(), 2);
        assert_eq!(catalog.find("echo").unwrap().description, "mine");
    }

    #[test]
    fn test_modules_are_searched_in_the_project_and_the_home_unless_told_otherwise() {
        let work = Some(PathBuf::from("/work"));
        let home = Some(PathBuf::from("/home/me"));
        let unset = |_: &str| None;

        assert_eq!(
            search_roots_with(unset, work.clone(), home.clone()),
            [
                PathBuf::from("/work/modules"),
                PathBuf::from("/home/me/.mimi/modules")
            ]
        );
        assert_eq!(
            search_roots_with(unset, None, home.clone()),
            [PathBuf::from("/home/me/.mimi/modules")]
        );

        let two = std::env::join_paths(["/a", "/b"]).unwrap();
        let named = |key: &str| (key == ROOTS_VAR).then(|| two.clone());
        assert_eq!(
            search_roots_with(named, work.clone(), home.clone()),
            [PathBuf::from("/a"), PathBuf::from("/b")]
        );

        let blank = |key: &str| (key == ROOTS_VAR).then(std::ffi::OsString::new);
        assert_eq!(search_roots_with(blank, work, home).len(), 2);
    }
}
