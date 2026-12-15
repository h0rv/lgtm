use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::diff::Engine;
use crate::domain::{Owner, RepoPattern, Section, TabName, TabSpec};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid config in {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("neither $XDG_CONFIG_HOME nor $HOME is set")]
    NoHome,
    #[error("refresh.interval_secs must be at least {min}, got {got}")]
    IntervalTooShort { min: u64, got: u64 },
    #[error("bad org {org:?}: {source}")]
    BadOrg {
        org: String,
        source: crate::domain::DomainError,
    },
}

pub const MIN_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    Comfy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Images {
    Auto,
    Blocks,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent setting from the config file"
)]
pub struct Config {
    pub tabs: Vec<TabSpec>,
    pub owner_tabs: bool,
    pub owner_tab_min: usize,
    pub key_hints: bool,
    pub vim: bool,
    pub density: Density,
    pub default_tab: Option<String>,
    pub sections: Vec<Section>,
    pub collapsed: Vec<Section>,
    pub refresh_interval: Duration,
    pub github_api: String,
    pub diff_engine: Engine,
    pub diff_split: bool,
    pub languages: BTreeMap<String, String>,
    pub clones: BTreeMap<String, PathBuf>,
    pub images: Images,
}

impl Config {
    #[must_use]
    pub fn clone_of(&self, repo: &str) -> Option<&Path> {
        self.clones
            .get(&repo.to_ascii_lowercase())
            .map(PathBuf::as_path)
    }

    #[must_use]
    pub fn language_for(&self, path: &str) -> Option<&str> {
        self.languages
            .iter()
            .find(|(glob, _)| wildmatch::WildMatch::new(glob).matches(path))
            .map(|(_, lang)| lang.as_str())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            owner_tabs: true,
            owner_tab_min: 2,
            key_hints: true,
            vim: true,
            density: Density::Comfy,
            default_tab: None,
            sections: Section::ALL.to_vec(),
            collapsed: vec![Section::MyDrafts],
            refresh_interval: Duration::from_secs(300),
            github_api: "https://api.github.com".to_owned(),
            diff_engine: Engine::Native,
            diff_split: false,
            languages: BTreeMap::new(),
            clones: BTreeMap::new(),
            images: Images::Auto,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    orgs: Vec<Owner>,
    #[serde(default)]
    tabs: Vec<TabSpec>,
    owner_tabs: Option<bool>,
    owner_tab_min: Option<usize>,
    key_hints: Option<bool>,
    vim: Option<bool>,
    density: Option<Density>,
    default_tab: Option<String>,
    sections: Option<Vec<Section>>,
    collapsed: Option<Vec<Section>>,
    #[serde(default)]
    refresh: RawRefresh,
    #[serde(default)]
    github: RawGitHub,
    #[serde(default)]
    diff: RawDiff,
    #[serde(default)]
    clones: BTreeMap<String, String>,
    images: Option<Images>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDiff {
    engine: Option<Engine>,
    split: Option<bool>,
    #[serde(default)]
    languages: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRefresh {
    interval_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGitHub {
    api_url: Option<String>,
}

impl Config {
    pub fn parse(text: &str, path: &Path) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })?;
        let defaults = Self::default();
        let refresh_interval = match raw.refresh.interval_secs {
            None => defaults.refresh_interval,
            Some(secs) if secs < MIN_INTERVAL.as_secs() => {
                return Err(ConfigError::IntervalTooShort {
                    min: MIN_INTERVAL.as_secs(),
                    got: secs,
                });
            }
            Some(secs) => Duration::from_secs(secs),
        };
        let mut sections = raw.sections.unwrap_or(defaults.sections);
        dedup_keep_first(&mut sections);
        let mut tabs = raw
            .orgs
            .iter()
            .map(|org| {
                let bad = |source| ConfigError::BadOrg {
                    org: org.to_string(),
                    source,
                };
                Ok(TabSpec {
                    name: TabName::parse(org.as_str()).map_err(bad)?,
                    repos: vec![RepoPattern::parse(format!("{org}/*")).map_err(bad)?],
                    exclude: Vec::new(),
                })
            })
            .collect::<Result<Vec<_>, ConfigError>>()?;
        tabs.extend(raw.tabs);
        Ok(Self {
            tabs,
            owner_tabs: raw.owner_tabs.unwrap_or(defaults.owner_tabs),
            owner_tab_min: raw.owner_tab_min.unwrap_or(defaults.owner_tab_min).max(1),
            key_hints: raw.key_hints.unwrap_or(defaults.key_hints),
            vim: raw.vim.unwrap_or(defaults.vim),
            density: raw.density.unwrap_or(defaults.density),
            default_tab: raw.default_tab,
            sections,
            collapsed: raw.collapsed.unwrap_or(defaults.collapsed),
            refresh_interval,
            diff_engine: raw.diff.engine.unwrap_or(defaults.diff_engine),
            diff_split: raw.diff.split.unwrap_or(defaults.diff_split),
            languages: raw.diff.languages,
            images: raw.images.unwrap_or(defaults.images),
            clones: raw
                .clones
                .into_iter()
                .map(|(repo, dir)| (repo.to_ascii_lowercase(), expand_home(&dir)))
                .collect(),
            github_api: raw
                .github
                .api_url
                .map_or(defaults.github_api, |u| u.trim_end_matches('/').to_owned()),
        })
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.to_owned(),
                source,
            }),
        }
    }
}

fn dedup_keep_first(sections: &mut Vec<Section>) {
    let mut seen = Vec::with_capacity(sections.len());
    sections.retain(|s| {
        let fresh = !seen.contains(s);
        seen.push(*s);
        fresh
    });
}

fn expand_home(dir: &str) -> PathBuf {
    match (dir.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        (Some(_) | None, _) => PathBuf::from(dir),
    }
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub cache_db: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self, ConfigError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.as_ref().map(|h| h.join(fallback)))
                .ok_or(ConfigError::NoHome)
        };
        Ok(Self {
            config: xdg("XDG_CONFIG_HOME", ".config")?.join("lgtm/config.toml"),
            cache_db: xdg("XDG_CACHE_HOME", ".cache")?.join("lgtm/cache.db"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse(text, Path::new("test.toml"))
    }

    #[test]
    fn parse_should_give_defaults_for_an_empty_file() {
        assert_eq!(parse("").ok(), Some(Config::default()));
    }

    #[test]
    fn parse_should_read_every_key() {
        let cfg = parse(
            r#"
            orgs = ["acme"]
            owner_tabs = false
            owner_tab_min = 3
            key_hints = false
            density = "comfy"
            images = "off"
            default_tab = "infra"
            sections = ["ready", "needs_review", "ready"]
            collapsed = []
            [[tabs]]
            name = "infra"
            repos = ["acme/*terraform*"]
            exclude = ["acme/old-terraform"]
            [refresh]
            interval_secs = 600
            [github]
            api_url = "https://ghe.example.com/api/v3/"
            [clones]
            "Acme/Web" = "/src/web"
            [diff]
            engine = "difft"
            split = true
            [diff.languages]
            "*.tpl" = "go"
            "charts/**/*.yaml" = "yaml"
            "#,
        );
        let cfg = cfg.unwrap_or_else(|e| unreachable!("{e}"));
        let names: Vec<&str> = cfg.tabs.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["acme", "infra"]);
        assert!(!cfg.owner_tabs);
        assert_eq!(cfg.owner_tab_min, 3);
        assert!(!cfg.key_hints);
        assert_eq!(cfg.density, Density::Comfy);
        assert_eq!(cfg.images, Images::Off);
        assert_eq!(cfg.default_tab.as_deref(), Some("infra"));
        assert_eq!(
            cfg.sections,
            vec![Section::ReadyToMerge, Section::NeedsMyReview]
        );
        assert_eq!(cfg.collapsed, vec![]);
        assert_eq!(cfg.refresh_interval, Duration::from_secs(600));
        assert_eq!(cfg.github_api, "https://ghe.example.com/api/v3");
        assert_eq!(cfg.diff_engine, crate::diff::Engine::Difft);
        assert!(cfg.diff_split);
        assert_eq!(cfg.clone_of("acme/web"), Some(Path::new("/src/web")));
        assert_eq!(cfg.language_for("deploy/main.tpl"), Some("go"));
        assert_eq!(
            cfg.language_for("charts/api/templates/x.yaml"),
            Some("yaml")
        );
        assert_eq!(cfg.language_for("src/main.rs"), None);
    }

    #[test]
    fn parse_should_reject_typos_and_tiny_intervals() {
        assert!(matches!(parse("org = []"), Err(ConfigError::Parse { .. })));
        assert!(matches!(
            parse("sections = [\"nope\"]"),
            Err(ConfigError::Parse { .. })
        ));
        assert!(matches!(
            parse("[[tabs]]\nname = \"x\"\nrepos = [\"no-slash\"]"),
            Err(ConfigError::Parse { .. })
        ));
        assert!(matches!(
            parse("[refresh]\ninterval_secs = 5"),
            Err(ConfigError::IntervalTooShort { .. })
        ));
    }
}
