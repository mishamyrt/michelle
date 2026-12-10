use std::{
    env,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use std::os::unix::process::CommandExt;

const DIRECTORIES: &[&str] = &[
    "src",
    "crates",
    "assets",
    "resources",
    "locales",
    "scripts",
    "db",
    ".cargo",
];
const ROOT_FILES: &[&str] = &["Cargo.toml", "Cargo.lock", "build.rs"];
const DEBOUNCE: Duration = Duration::from_secs(1);
const TICK: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Daemon,
    App,
}

fn target(path: &Path) -> Option<Target> {
    if path.starts_with("crates/michelle-core")
        || path.starts_with("crates/michelle-daemon")
        || path.starts_with("db")
    {
        Some(Target::Daemon)
    } else if DIRECTORIES.iter().any(|dir| path.starts_with(dir))
        || ROOT_FILES.iter().any(|file| path == Path::new(file))
    {
        Some(Target::App)
    } else {
        None
    }
}

struct Dev {
    events: Receiver<notify::Result<Event>>,
    stop: Arc<AtomicBool>,
    root: PathBuf,
    bundle: PathBuf,
    daemon: PathBuf,
    app: Option<Child>,
    pending: Option<(Target, Instant)>,
}

pub fn run() -> Result<()> {
    let debug = env::current_dir()?
        .join(env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()))
        .join("debug");
    let (sender, events) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event| {
        let _ = sender.send(event);
    })?;
    let root = env::current_dir()?;
    watcher.watch(&root, RecursiveMode::NonRecursive)?;
    for directory in DIRECTORIES {
        watcher.watch(&root.join(directory), RecursiveMode::Recursive)?;
    }
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone())?;
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())?;
    let mut dev = Dev {
        events,
        stop,
        root,
        bundle: debug.join("Michelle Debug.app"),
        daemon: debug.join("michelle-debug-daemon"),
        app: None,
        pending: Some((Target::App, Instant::now())),
    };
    let result = dev.watch();
    let shutdown = dev.stop_app();
    result.and(shutdown)
}

impl Dev {
    fn collect(&mut self) -> Result<()> {
        for event in self.events.try_iter() {
            let event = event?;
            if !matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) | EventKind::Any
            ) {
                continue;
            }
            for path in event.paths {
                if let Some(changed) = path.strip_prefix(&self.root).ok().and_then(target) {
                    let queued = self
                        .pending
                        .map_or(changed, |(pending, _)| pending.max(changed));
                    self.pending = Some((queued, Instant::now() + DEBOUNCE));
                }
            }
        }
        Ok(())
    }

    fn app_exited(&mut self) -> Result<bool> {
        if let Some(app) = &mut self.app
            && let Some(status) = app.try_wait()?
        {
            self.app = None;
            self.stop.store(true, Ordering::Relaxed);
            ensure!(status.success(), "opening Michelle Debug failed: {status}");
            eprintln!("Michelle Debug exited; stopping the watcher.");
            return Ok(true);
        }
        Ok(false)
    }

    fn stop_app(&mut self) -> Result<()> {
        let Some(mut app) = self.app.take() else {
            return Ok(());
        };
        if app.try_wait()?.is_none() {
            // The development launcher owns the debug app's lifetime.
            Command::new("pkill")
                .args(["-TERM", "-x", "Michelle Debug"])
                .status()?;
            app.wait()?;
        }
        Ok(())
    }

    fn build(&mut self, command: &mut Command) -> Result<Option<ExitStatus>> {
        let mut child = command
            .process_group(0)
            .spawn()
            .with_context(|| format!("starting {command:?}"))?;
        let result = (|| {
            loop {
                self.collect()?;
                self.app_exited()?;
                if let Some(status) = child.try_wait()? {
                    return Ok(Some(status));
                }
                if self.stop.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                std::thread::sleep(TICK);
            }
        })();
        if !matches!(result, Ok(Some(_))) {
            // The shell and its Cargo descendants share this build's process group.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGTERM) };
            child.wait()?;
        }
        result
    }

    fn watch(&mut self) -> Result<()> {
        while !self.stop.load(Ordering::Relaxed) {
            self.collect()?;
            if self.app_exited()? {
                break;
            }
            let Some((target, due)) = self.pending else {
                std::thread::sleep(TICK);
                continue;
            };
            if Instant::now() < due {
                std::thread::sleep(TICK);
                continue;
            }
            self.pending = None;
            eprintln!("Building development daemon...");
            let daemon = self.build(Command::new("cargo").args([
                "build",
                "--locked",
                "-p",
                "michelle-daemon",
                "--features",
                "dev-binary",
                "--bin",
                "michelle-debug-daemon",
            ]))?;
            let bundle = match daemon {
                Some(status)
                    if status.success()
                        && target == Target::App
                        && !self.stop.load(Ordering::Relaxed) =>
                {
                    eprintln!("Building debug app bundle...");
                    self.build(Command::new("sh").args(["scripts/bundle.sh", "debug"]))?
                }
                result => result,
            };
            let Some(status) = bundle else { break };
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            if !status.success() {
                ensure!(
                    self.app.is_some(),
                    "initial development build failed: {status}"
                );
                eprintln!("Build failed; keeping the current app open.");
                continue;
            }
            self.collect()?;
            if target == Target::App && !matches!(self.pending, Some((Target::App, _))) {
                self.stop_app()?;
                eprintln!("Launching {}", self.bundle.display());
                self.app = Some(
                    Command::new("open")
                        .args(["-n", "-W"])
                        .arg(&self.bundle)
                        .env("MICHELLE_DAEMON_PATH", &self.daemon)
                        .process_group(0)
                        .spawn()?,
                );
            } else if target == Target::Daemon {
                eprintln!("Daemon rebuilt; Michelle will hot-swap it.");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_edits_do_not_require_relaunching_the_app() {
        assert!(target(Path::new("crates/michelle-core/src/lib.rs")) == Some(Target::Daemon));
        assert!(target(Path::new("db/migrations/0003_test.sql")) == Some(Target::Daemon));
        assert!(target(Path::new("crates/michelle-client/src/lib.rs")) == Some(Target::App));
        assert!(target(Path::new("Cargo.lock")) == Some(Target::App));
        assert!(target(Path::new("target/debug/michelle")).is_none());
    }
}
