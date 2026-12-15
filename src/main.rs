mod app;
mod cache;
mod config;
mod demo;
mod diff;
mod domain;
mod editor;
mod forge;
mod github;
mod highlight;
mod markdown;
mod notes;
mod page;
mod page_view;
mod review;
mod text;
mod view;

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{
    self as ct, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
};
use crossterm::execute;
use jiff::Timestamp;

use crate::app::{App, Effect, Event, update};
use crate::cache::{Cache, Snapshot};
use crate::config::Images;
use crate::config::{Config, Paths};
use crate::diff::Engine;
use crate::domain::{CommitSha, CrKey, FileStatus, RepoPath};
use crate::forge::{ForgeError, ForgeProvider};
use crate::github::GitHubProvider;
use crate::notes::Notes;
use crate::page::{DiffJob, ImageJob, Shown, Stored, Want};
use crate::review::Posted;
use ratatui_image::Resize;
use ratatui_image::picker::Picker;

const USAGE: &str = "\
lgtm: pull request triage and review

usage: lgtm            open the dashboard
       lgtm --print    sync, then print the inbox as tab-separated lines
       lgtm --demo     try it on made-up pull requests, no token needed
       lgtm --version

config: $XDG_CONFIG_HOME/lgtm/config.toml (default ~/.config/lgtm/config.toml)
token:  $GH_TOKEN, $GITHUB_TOKEN, or `gh auth token`";

#[derive(Debug, thiserror::Error)]
enum MainError {
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Cache(#[from] cache::CacheError),
    #[error(transparent)]
    Forge(#[from] ForgeError),
    #[error("terminal: {0}")]
    Io(#[from] io::Error),
    #[error("unknown argument {0:?}\n\n{USAGE}")]
    Usage(String),
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lgtm: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), MainError> {
    let started = Instant::now();
    let arg = std::env::args().nth(1);
    let demo = arg.as_deref() == Some("--demo");
    match arg.as_deref() {
        None | Some("--demo") => {}
        Some("--print") => return print_inbox(),
        Some("-h" | "--help") => return write_out(USAGE),
        Some("-V" | "--version") => return write_out(concat!("lgtm ", env!("CARGO_PKG_VERSION"))),
        Some(other) => return Err(MainError::Usage(other.to_owned())),
    }

    let mut paths = Paths::from_env()?;
    let config = if demo {
        paths.cache_db = std::env::temp_dir().join(format!("lgtm-demo-{}.db", std::process::id()));
        Config::default()
    } else {
        Config::load(&paths.config)?
    };
    let mut cache = Cache::open(&paths.cache_db)?;
    let snapshot = cache.load().unwrap_or(None);
    let mut app_drafts = std::collections::HashMap::new();
    let forge = Arc::new(LazyForge {
        api: (!demo).then(|| config.github_api.clone()),
        cell: OnceLock::new(),
    });

    for json in cache
        .recall_prefix(review::DRAFT_PREFIX)
        .unwrap_or_default()
    {
        if let Ok(stored) = serde_json::from_str::<review::StoredDraft>(&json) {
            app_drafts.insert(stored.key, stored.draft);
        }
    }

    let mut terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture, EnableFocusChange)?;
    let size = terminal.size()?;
    let mut app = App::new(
        config,
        snapshot,
        (size.width, size.height),
        Timestamp::now(),
    );
    app.drafts = app_drafts;
    let (tx, rx) = mpsc::channel::<Event>();
    let rt = Runtime {
        forge,
        tx,
        cache_db: paths.cache_db.clone(),
        picker: OnceLock::new(),
    };
    let result = event_loop(&mut terminal, &mut app, &mut cache, &rt, &rx, started);
    execute!(io::stdout(), DisableMouseCapture, DisableFocusChange)?;
    ratatui::restore();
    if demo {
        drop(cache);
        let _ = std::fs::remove_file(&paths.cache_db);
    }
    result
}

// Built on the first worker that needs it: `gh auth token` alone takes ~45ms,
// which would triple the time to the first frame.
#[derive(Debug)]
struct LazyForge {
    /// `None` runs the demo.
    api: Option<String>,
    cell: OnceLock<Result<Arc<dyn ForgeProvider>, String>>,
}

impl LazyForge {
    fn get(&self) -> Result<Arc<dyn ForgeProvider>, String> {
        self.cell
            .get_or_init(|| provider(self.api.as_deref()).map_err(|e| e.to_string()))
            .clone()
    }
}

fn provider(api: Option<&str>) -> Result<Arc<dyn ForgeProvider>, ForgeError> {
    let Some(api) = api else {
        return Ok(Arc::new(demo::DemoForge::new(Timestamp::now())?));
    };
    let token = github::token_from_env()?;
    Ok(Arc::new(GitHubProvider::new(api, &token)?))
}

#[derive(Debug, Clone)]
struct Runtime {
    forge: Arc<LazyForge>,
    tx: Sender<Event>,
    cache_db: PathBuf,
    picker: OnceLock<Picker>,
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    cache: &mut Cache,
    rt: &Runtime,
    rx: &Receiver<Event>,
    started: Instant,
) -> Result<(), MainError> {
    let mut effects = app.startup();
    let mut last_tick = Instant::now();
    let mut dirty = true;
    let mut first_frame: Option<Duration> = None;
    loop {
        for effect in effects.drain(..) {
            if !run_effect(effect, app, cache, rt, terminal)? {
                report_timing(first_frame);
                return Ok(());
            }
        }
        if dirty {
            terminal.draw(|frame| view::view(app, frame))?;
            if first_frame.is_none() {
                first_frame = Some(started.elapsed());
                // Asked after the first frame: a terminal that never answers costs a 2s timeout.
                if let Some(picker) = pick_graphics(app.config.images) {
                    let _ = rt.picker.set(picker);
                    app.images_ready = true;
                }
            }
        }
        let tick = if app.preview_pending() {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        };
        let events = next_events(rx, app.busy(), tick, &mut last_tick)?;
        dirty = !events.is_empty();
        for event in events {
            app.now = Timestamp::now();
            effects.extend(update(app, event));
        }
    }
}

fn next_events(
    rx: &Receiver<Event>,
    busy: bool,
    tick: Duration,
    last_tick: &mut Instant,
) -> io::Result<Vec<Event>> {
    let wait = if busy {
        Duration::from_millis(30)
    } else {
        Duration::from_millis(250)
    };
    let mut events = Vec::new();
    if ct::poll(wait)? {
        events.extend(convert(ct::read()?));
        while ct::poll(Duration::ZERO)? {
            events.extend(convert(ct::read()?));
        }
    }
    events.extend(rx.try_iter());
    if last_tick.elapsed() >= tick {
        *last_tick = Instant::now();
        events.push(Event::Tick);
    }
    Ok(events)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "consumes crossterm events one by one from read()"
)]
fn convert(event: ct::Event) -> Option<Event> {
    match event {
        ct::Event::Key(k) => Some(Event::Key(k)),
        ct::Event::Mouse(m) => Some(Event::Mouse(m)),
        ct::Event::Resize(w, h) => Some(Event::Resize(w, h)),
        ct::Event::FocusGained => Some(Event::Focus(true)),
        ct::Event::FocusLost => Some(Event::Focus(false)),
        ct::Event::Paste(_) => None,
    }
}

fn run_effect(
    effect: Effect,
    app: &mut App,
    cache: &mut Cache,
    rt: &Runtime,
    terminal: &mut ratatui::DefaultTerminal,
) -> Result<bool, MainError> {
    match effect {
        Effect::Quit => return Ok(false),
        Effect::Sync => rt.spawn(
            |f| Event::Synced(f.list_open()),
            |e| Event::Synced(Err(ForgeError::Api(e))),
        ),
        Effect::Approve(crs) => {
            let keys: Vec<_> = crs.iter().map(|cr| cr.key.clone()).collect();
            rt.spawn(
                move |f| Event::Approved(f.approve_many(&crs)),
                move |e| {
                    Event::Approved(
                        keys.into_iter()
                            .map(|k| (k, Err(ForgeError::Api(e.clone()))))
                            .collect(),
                    )
                },
            );
        }
        Effect::Open(url) => {
            if let Err(e) = open::that_detached(url.as_str()) {
                app.say(format!("cannot open browser: {e}"), true);
            }
        }
        Effect::Save(snapshot) => {
            if let Err(e) = cache.save(&snapshot) {
                app.say(format!("cache write failed: {e}"), true);
            }
        }
        Effect::Remember(key, value) => {
            if let Err(e) = cache.remember(&key, &value) {
                app.say(format!("cache write failed: {e}"), true);
            }
        }
        Effect::Fetch(want) => fetch(want, cache, rt),
        Effect::Forget(key) => {
            if let Err(e) = cache.forget(&key) {
                app.say(format!("cache write failed: {e}"), true);
            }
        }
        Effect::Edit { purpose, text } => {
            let edited = edit_text(terminal, &text)?;
            let _ = rt.tx.send(Event::Edited {
                purpose,
                text: edited,
            });
        }
        Effect::Submit(job) => {
            let (key, ready) = *job;
            rt.post(key, Posted::Review, move |f, k| f.submit_review(k, &ready));
        }
        Effect::Reply(key, thread, body) => {
            rt.post(key, Posted::Reply, move |f, _| f.reply(&thread, &body));
        }
        Effect::Resolve(key, thread, resolved) => {
            rt.post(key, Posted::Resolve, move |f, _| {
                f.set_resolved(&thread, resolved)
            });
        }
        Effect::Merge(cr) => {
            let key = cr.key.clone();
            let fail = key.clone();
            rt.spawn(
                move |f| {
                    Event::Merged(
                        key,
                        f.merge(&cr.key, &cr.base_ref, &cr.head_sha)
                            .map_err(|e| e.to_string()),
                    )
                },
                move |e| Event::Merged(fail, Err(e)),
            );
        }
        Effect::Viewed(key, pr, path, viewed) => {
            rt.post(key, Posted::Viewed, move |f, _| {
                f.set_viewed(&pr, &path, viewed)
            });
        }
        Effect::Export(notes) => match export_notes(&rt.cache_db, &notes) {
            Ok(path) => app.say(format!("notes saved to {}", path.display()), false),
            Err(e) => app.say(format!("cannot write notes: {e}"), true),
        },
    }
    Ok(true)
}

fn recall<T: serde::de::DeserializeOwned>(cache: &Cache, slot: &str) -> Option<Stored<T>> {
    let json = cache.recall(slot).ok().flatten()?;
    serde_json::from_str(&json).ok()
}

fn fetch(want: Want, cache: &Cache, rt: &Runtime) {
    match want {
        Want::Detail(key, head) => {
            if let Some(stored) = recall(cache, &page::detail_slot(&key)) {
                let _ = rt.tx.send(Event::Detail {
                    key: key.clone(),
                    head: stored.head,
                    result: Ok(stored.value),
                    cached: true,
                });
            }
            let fail_key = (key.clone(), head.clone());
            rt.spawn(
                move |f| Event::Detail {
                    result: f.detail(&key).map_err(|e| e.to_string()),
                    key,
                    head,
                    cached: false,
                },
                move |e| Event::Detail {
                    key: fail_key.0,
                    head: fail_key.1,
                    result: Err(e),
                    cached: false,
                },
            );
        }
        Want::Recall(key) => {
            if let Some(stored) = recall(cache, &page::detail_slot(&key)) {
                let _ = rt.tx.send(Event::Detail {
                    key,
                    head: stored.head,
                    result: Ok(stored.value),
                    cached: true,
                });
            }
        }
        Want::Files(key, head) => {
            if let Some(stored) = recall(cache, &page::files_slot(&key)) {
                let _ = rt.tx.send(Event::Files {
                    key: key.clone(),
                    head: stored.head,
                    result: Ok(stored.value),
                    cached: true,
                });
            }
            let fail_key = (key.clone(), head.clone());
            rt.spawn(
                move |f| Event::Files {
                    result: f.files(&key).map_err(|e| e.to_string()),
                    key,
                    head,
                    cached: false,
                },
                move |e| Event::Files {
                    key: fail_key.0,
                    head: fail_key.1,
                    result: Err(e),
                    cached: false,
                },
            );
        }
        Want::Image(job) => {
            let Some(picker) = rt.picker.get().cloned() else {
                return;
            };
            let fail_key = job.key.clone();
            rt.spawn(
                move |f| Event::Image {
                    result: show_image(f, &picker, &job),
                    key: job.key,
                },
                move |e| Event::Image {
                    key: fail_key,
                    result: Err(e),
                },
            );
        }
        Want::Diff(job) => {
            let fail_key = job.key.clone();
            let db = rt.cache_db.clone();
            rt.spawn(
                move |f| {
                    let cache = Cache::open(&db).ok();
                    let contents = Contents {
                        forge: f,
                        cache: cache.as_ref(),
                        clone: job.clone.as_deref(),
                    };
                    Event::Diff {
                        result: render_diff(&contents, &job),
                        key: job.key,
                    }
                },
                move |e| Event::Diff {
                    key: fail_key,
                    result: Err(e),
                },
            );
        }
    }
}

struct Contents<'a> {
    forge: &'a dyn ForgeProvider,
    cache: Option<&'a Cache>,
    clone: Option<&'a std::path::Path>,
}

impl Contents<'_> {
    fn cached<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        slot: &str,
        load: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if let Some(hit) = self
            .cache
            .and_then(|c| c.recall(slot).ok().flatten())
            .and_then(|json| serde_json::from_str(&json).ok())
        {
            return Ok(hit);
        }
        let value = load()?;
        if let (Some(cache), Ok(json)) = (self.cache, serde_json::to_string(&value)) {
            let _ = cache.remember(slot, &json);
        }
        Ok(value)
    }

    fn merge_base(&self, job: &DiffJob) -> Result<CommitSha, String> {
        let (cr, head) = (&job.key.cr, &job.key.head);
        let slot = format!("mergebase:{cr}:{}:{}", job.base, head.as_str());
        self.cached(&slot, || {
            self.forge
                .merge_base(cr, &job.base, head)
                .map_err(|e| e.to_string())
        })
    }

    fn file(&self, cr: &CrKey, rev: &CommitSha, path: &RepoPath) -> Result<Option<String>, String> {
        let slot = format!("file:{}:{}:{path}", cr.repo, rev.as_str());
        self.cached(&slot, || {
            match self.clone.map(|dir| git_show(dir, rev, path)) {
                Some(Local::Found(text)) => return Ok(Some(text)),
                Some(Local::Absent) => return Ok(None),
                Some(Local::Unknown) | None => {}
            }
            self.forge.file_at(cr, rev, path).map_err(|e| e.to_string())
        })
    }
}

enum Local {
    Found(String),
    Absent,
    Unknown,
}

fn git_show(dir: &std::path::Path, rev: &CommitSha, path: &RepoPath) -> Local {
    let Ok(out) = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("show")
        .arg(format!("{}:{path}", rev.as_str()))
        .output()
    else {
        return Local::Unknown;
    };
    if out.status.success() {
        return String::from_utf8(out.stdout).map_or(Local::Unknown, Local::Found);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if err.contains("does not exist in") || err.contains("exists on disk, but not in") {
        Local::Absent
    } else {
        Local::Unknown
    }
}

fn render_diff(contents: &Contents<'_>, job: &DiffJob) -> Result<Vec<diff::Row>, String> {
    let file = &job.file;
    let path = file.path.as_str();
    let lang = job.key.lang.as_deref();
    let unified = || {
        file.patch
            .as_deref()
            .ok_or_else(|| "no patch for this file".to_owned())
    };
    match job.key.engine {
        Engine::Native => Ok(diff::native(unified()?, path, lang)),
        Engine::Delta => diff::delta(unified()?, path, lang, job.key.width, job.key.split)
            .map_err(|e| e.to_string()),
        Engine::Difft => {
            let (cr, head) = (&job.key.cr, &job.key.head);
            let base = contents.merge_base(job)?;
            let old_path = file.old_path.as_ref().unwrap_or(&file.path);
            let before = if file.status == FileStatus::Added {
                None
            } else {
                contents.file(cr, &base, old_path)?
            };
            let after = if file.status == FileStatus::Removed {
                None
            } else {
                contents.file(cr, head, &file.path)?
            };
            diff::difft(
                before.as_deref(),
                after.as_deref(),
                path,
                lang,
                job.key.width,
                job.key.split,
            )
            .map_err(|e| e.to_string())
        }
    }
}

fn pick_graphics(mode: Images) -> Option<Picker> {
    match mode {
        Images::Off => None,
        Images::Blocks => Some(Picker::halfblocks()),
        Images::Auto => Some(Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks())),
    }
}

const MAX_IMAGE_ROWS: u16 = 24;

fn show_image(forge: &dyn ForgeProvider, picker: &Picker, job: &ImageJob) -> Result<Shown, String> {
    let bytes = forge.image(&job.url).map_err(|e| e.to_string())?;
    let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let room = ratatui::layout::Size::new(job.key.width, MAX_IMAGE_ROWS);
    let size = Resize::Fit(None).size_for(&image, picker.font_size(), room);
    let protocol = picker
        .new_protocol(image, size, Resize::Fit(None))
        .map_err(|e| e.to_string())?;
    Ok(Shown {
        protocol,
        cols: size.width,
        rows: size.height.max(1),
    })
}

fn export_notes(cache_db: &std::path::Path, notes: &Notes) -> io::Result<PathBuf> {
    let dir = cache_db
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("notes");
    std::fs::create_dir_all(&dir)?;
    let stem = dir.join(notes.file_stem());
    let md = stem.with_extension("md");
    std::fs::write(&md, notes.markdown())?;
    let json = serde_json::to_string_pretty(notes).map_err(io::Error::other)?;
    std::fs::write(stem.with_extension("json"), json)?;
    Ok(md)
}

fn edit_text(
    terminal: &mut ratatui::DefaultTerminal,
    text: &str,
) -> Result<Option<String>, MainError> {
    let file = tempfile::Builder::new()
        .prefix("lgtm-")
        .suffix(".md")
        .tempfile()?;
    std::fs::write(file.path(), text)?;
    execute!(io::stdout(), DisableMouseCapture, DisableFocusChange)?;
    ratatui::restore();
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_owned());
    // Run through sh so an editor with flags, like "code --wait", works.
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("lgtm")
        .arg(file.path())
        .status();
    *terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture, EnableFocusChange)?;
    terminal.clear()?;
    match status {
        Ok(s) if s.success() => Ok(Some(std::fs::read_to_string(file.path())?)),
        Ok(_) | Err(_) => Ok(None),
    }
}

impl Runtime {
    fn post(
        &self,
        key: CrKey,
        what: Posted,
        job: impl FnOnce(&dyn ForgeProvider, &CrKey) -> Result<(), ForgeError> + Send + 'static,
    ) {
        let fail_key = key.clone();
        self.spawn(
            move |f| Event::Posted {
                result: job(f, &key).map_err(|e| e.to_string()),
                key,
                what,
            },
            move |e| Event::Posted {
                key: fail_key,
                what,
                result: Err(e),
            },
        );
    }

    fn spawn(
        &self,
        job: impl FnOnce(&dyn ForgeProvider) -> Event + Send + 'static,
        fail: impl FnOnce(String) -> Event + Send + 'static,
    ) {
        let (forge, tx) = (Arc::clone(&self.forge), self.tx.clone());
        thread::spawn(move || {
            let event = match forge.get() {
                Ok(f) => job(f.as_ref()),
                Err(e) => fail(e),
            };
            // The receiver only drops when the app is quitting.
            let _ = tx.send(event);
        });
    }
}

fn report_timing(first_frame: Option<Duration>) {
    if std::env::var_os("LGTM_TIMING").is_some()
        && let Some(t) = first_frame
    {
        eprintln!("first frame after {:.1} ms", t.as_secs_f64() * 1000.0);
    }
}

fn write_out(text: &str) -> Result<(), MainError> {
    let mut out = io::stdout().lock();
    match writeln!(out, "{text}") {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.into()),
        Ok(()) | Err(_) => Ok(()),
    }
}

fn print_inbox() -> Result<(), MainError> {
    let paths = Paths::from_env()?;
    let config = Config::load(&paths.config)?;
    let inbox = provider(Some(&config.github_api))?.list_open()?;
    let mut cache = Cache::open(&paths.cache_db)?;
    cache.save(&Snapshot {
        viewer: inbox.viewer.clone(),
        crs: inbox.crs.clone(),
        synced_at: Timestamp::now(),
        budget: inbox.budget,
    })?;
    let mut text = String::new();
    for section in &config.sections {
        for cr in inbox
            .crs
            .iter()
            .filter(|cr| domain::classify(cr, &inbox.viewer) == Some(*section))
        {
            let checks = format!("{:?}", cr.checks.status()).to_lowercase();
            let _ = writeln!(
                text,
                "{section:?}\t{}\t{}\t{checks}\t{}",
                cr.key, cr.author, cr.title
            );
        }
    }
    write_out(text.trim_end())
}
