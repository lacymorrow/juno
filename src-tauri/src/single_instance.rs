//! # Only one Juno runs
//!
//! Two copies fight over the global hotkeys and the microphone, so a second
//! launch hands itself to the copy already running and exits.
//!
//! Each kind of build has its own key. A second launch of a release build goes
//! to the running release. A branch build (`JUNO_BUILD_KIND=branch`) has its
//! own, so a tester's build still runs beside the installed app, and a second
//! launch of it goes to the running branch build. Debug builds take no lock
//! (`tauri:dev:multi` runs several on purpose). Whoever starts beside a copy of
//! another kind logs one line saying so.
//!
//! macOS and Linux: [`preflight`] runs before anything else is set up. It takes
//! an `flock` on `<app data>/<key>.lock`, which the kernel drops when the
//! process dies, and listens on `<key>.sock` beside it. A second launch sends
//! its arguments there and returns. Windows uses `tauri-plugin-single-instance`
//! (registered in `lib.rs`, release builds only) and feeds [`receive`].
//!
//! A launch that arrives before the bar window exists is held until [`open`].
//!
//! The listener answers "ok" before [`open`] has run, so the second launch has
//! already exited when it does. If startup then dies before the bar window
//! exists, that launch is lost: the person sees nothing happen and opens Juno
//! again. The alternative, answering only after the window exists, would hold a
//! second launch open for the whole of startup and break the quit handshake, so
//! the small loss is the accepted trade.
//!
//! The socket takes whatever arrives on it as a command (`deep_link::handle_url`),
//! so the app data dir is set to 0700 and only its owner can reach it. The socket
//! path must also fit `sun_path` (104 bytes on macOS, 108 on Linux); a longer one
//! cannot be bound and is logged by length, with single instance off.
//!
//! Everything fails open: if the lock cannot be taken for any reason other than
//! another copy holding it, Juno starts as before.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

/// Which lock a build takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildKind {
    Release,
    Branch,
    /// A debug build: no lock.
    Dev,
}

impl BuildKind {
    pub fn current() -> Self {
        if cfg!(debug_assertions) {
            Self::Dev
        } else if crate::updater::is_branch_build() {
            Self::Branch
        } else {
            Self::Release
        }
    }

    /// The name of this kind's lock. `None`: it is not limited to one copy.
    pub fn key(self) -> Option<&'static str> {
        match self {
            Self::Release => Some("release"),
            Self::Branch => Some("branch"),
            Self::Dev => None,
        }
    }
}

/// What a launch does, given the kinds of build already holding a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Start. `beside_another` is true when a copy of another kind is running.
    Run { beside_another: bool },
    /// A copy of this kind is running: give it the launch and exit.
    HandOff,
}

pub fn decide(own: BuildKind, running: &[BuildKind]) -> Decision {
    if own.key().is_some() && running.contains(&own) {
        Decision::HandOff
    } else {
        Decision::Run {
            beside_another: !running.is_empty(),
        }
    }
}

/// What a second launch sends to the copy already running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// So a copy can tell its own relaunch from a person opening Juno again.
    pub parent_pid: u32,
    /// The command line, program path first.
    pub args: Vec<String>,
}

/// The running copy's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// "I have it." The second launch exits.
    Accept,
    /// "I am on my way out." The second launch waits for the lock.
    Wait,
}

/// Restart (an update, a permission grant) starts the new process while the old
/// one is still alive. Accepting that launch would leave no Juno at all.
pub fn answer(quitting: bool, own_pid: u32, launch: &Launch) -> Answer {
    if quitting || launch.parent_pid == own_pid {
        Answer::Wait
    } else {
        Answer::Accept
    }
}

/// Follow the `juno://` links a launch carried, or else bring Juno forward.
#[derive(Debug, PartialEq, Eq)]
pub enum Request<'a> {
    Follow(Vec<&'a str>),
    ComeForward,
}

pub fn request(args: &[String]) -> Request<'_> {
    let links: Vec<&str> = args
        .iter()
        .skip(1)
        .map(String::as_str)
        .filter(|arg| crate::deep_link::parse(arg).is_some())
        .collect();
    if links.is_empty() {
        Request::ComeForward
    } else {
        Request::Follow(links)
    }
}

/// Launches waiting for somewhere to go.
pub struct Inbox<T> {
    target: Option<T>,
    held: Vec<Launch>,
}

impl<T: Clone> Inbox<T> {
    pub const fn new() -> Self {
        Self {
            target: None,
            held: Vec::new(),
        }
    }

    /// The launch and where to send it, or `None` if it is being held.
    pub fn receive(&mut self, launch: Launch) -> Option<(T, Launch)> {
        match &self.target {
            Some(target) => Some((target.clone(), launch)),
            None => {
                self.held.push(launch);
                None
            }
        }
    }

    /// There is somewhere to go now. Returns what was held.
    pub fn open(&mut self, target: T) -> Vec<Launch> {
        self.target = Some(target);
        std::mem::take(&mut self.held)
    }
}

impl<T: Clone> Default for Inbox<T> {
    fn default() -> Self {
        Self::new()
    }
}

static INBOX: Mutex<Inbox<AppHandle>> = Mutex::new(Inbox::new());

fn inbox() -> std::sync::MutexGuard<'static, Inbox<AppHandle>> {
    INBOX.lock().unwrap_or_else(|e| e.into_inner())
}

/// Another launch of this build arrived.
pub fn receive(launch: Launch) {
    let ready = inbox().receive(launch);
    if let Some((app, launch)) = ready {
        deliver(&app, &launch, 0);
    }
}

/// The bar window exists: deliver what arrived while Juno was starting, and
/// everything after it as it comes. Call from setup.
pub fn open(app: &AppHandle) {
    let held = inbox().open(app.clone());
    for launch in held {
        deliver(app, &launch, crate::deep_link::COLD_LAUNCH_SETTLE_MS);
    }
}

fn deliver(app: &AppHandle, launch: &Launch, settle_ms: u64) {
    match request(&launch.args) {
        Request::Follow(links) => {
            for link in links {
                crate::deep_link::handle_url(app, link, settle_ms);
            }
        }
        Request::ComeForward => crate::window_management::come_forward(app),
    }
}

/// The running copy is quitting: later launches wait for it to be gone. The
/// lock itself is left for the kernel to drop at process exit, so nothing starts
/// while the exit cleanup and a pending update install are still running.
///
/// Call it at the START of every way out, not at `RunEvent::Exit`: a launch that
/// arrives between the quit beginning and `Exit` would otherwise be accepted,
/// exit, and leave no Juno running (LAC-9538, 3 of 4 trials at a 0-0.15s gap).
/// Safe to call twice. Nothing in Juno prevents an exit once requested; if that
/// ever changes, the code that prevents it must undo this.
pub fn quitting() {
    #[cfg(unix)]
    unix::mark_quitting(&unix::QUITTING);
}

/// Whether to carry on starting. `false`: a running copy took this launch.
///
/// Call after logging is up and before anything touches the Keychain, the
/// hotkeys or the microphone.
pub fn preflight(identifier: &str) -> bool {
    #[cfg(unix)]
    {
        unix::preflight(identifier)
    }
    #[cfg(not(unix))]
    {
        let _ = identifier;
        true
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use clap::Parser;
    use tracing::{info, warn};

    use super::{answer, decide, Answer, BuildKind, Decision, Launch};

    pub(super) static QUITTING: AtomicBool = AtomicBool::new(false);

    pub(super) fn mark_quitting(flag: &AtomicBool) {
        flag.store(true, Ordering::SeqCst);
    }

    /// Held for the life of the process.
    static LOCK: OnceLock<File> = OnceLock::new();

    const ACCEPTED: &str = "ok";
    const WAIT: &str = "wait";
    /// One exchange over the socket.
    const IO_TIMEOUT: Duration = Duration::from_secs(2);
    /// How long to wait for a copy that holds the lock but will not take the
    /// launch: longer than a quit's cleanup. After it, that copy is stuck and a
    /// working Juno matters more than a single one.
    const TAKEOVER_BUDGET: Duration = Duration::from_secs(15);
    const RETRY_EVERY: Duration = Duration::from_millis(100);
    const MAX_MESSAGE: u64 = 64 * 1024;

    pub(super) fn preflight(identifier: &str) -> bool {
        let args: Vec<String> = std::env::args_os()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        if !is_app_launch(&args) {
            return true;
        }
        let Some(dir) = dirs::data_dir().map(|d| d.join(identifier)) else {
            return true;
        };
        match ensure_private_dir(&dir) {
            Err(e) => {
                warn!("[SingleInstance] No place for the lock ({e}); starting anyway");
                return true;
            }
            Ok(Some(e)) => {
                warn!("[SingleInstance] Could not make {dir:?} private ({e}); keeping the lock");
            }
            Ok(None) => {}
        }
        let launch = Launch {
            parent_pid: std::os::unix::process::parent_id(),
            args,
        };
        match claim(&dir, BuildKind::current(), &launch, TAKEOVER_BUDGET) {
            Claim::Run(lock) => {
                if let Some((lock, socket)) = lock {
                    if !socket_path_fits(&socket) {
                        // `bind` would refuse it. A lock nobody answers for
                        // would stall every later launch for the whole budget,
                        // so let it go.
                        warn!(
                            "[SingleInstance] Cannot hear later launches on a {}-byte socket path \
                             (limit {SOCKET_PATH_LIMIT})",
                            socket.as_os_str().len(),
                        );
                    } else {
                        match listen(&socket, &QUITTING, super::receive) {
                            // Preflight runs once, so the slot is empty.
                            Ok(()) => {
                                let _ = LOCK.set(lock);
                            }
                            Err(e) => warn!("[SingleInstance] Cannot hear later launches: {e}"),
                        }
                    }
                }
                true
            }
            Claim::HandedOff => false,
        }
    }

    /// Bytes a socket path may use, counting the terminating NUL: `sun_path` is
    /// 104 on macOS, 108 on Linux.
    #[cfg(target_os = "macos")]
    pub(super) const SOCKET_PATH_LIMIT: usize = 103;
    #[cfg(not(target_os = "macos"))]
    pub(super) const SOCKET_PATH_LIMIT: usize = 107;

    /// Whether `bind` can take this path.
    pub(super) fn socket_path_fits(socket: &Path) -> bool {
        socket.as_os_str().len() <= SOCKET_PATH_LIMIT
    }

    /// Create the app data dir, and make it the owner's alone: whoever can reach
    /// the socket can send Juno links. A new dir is born 0700, never 0755 for a
    /// moment. `Err` means there is no dir. `Ok(Some(e))` means the dir exists
    /// and is usable but could not be tightened (not ours to chmod), so the
    /// caller keeps the lock and logs.
    pub(super) fn ensure_private_dir(dir: &Path) -> io::Result<Option<io::Error>> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        Ok(std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).err())
    }

    /// A launch of the app itself. Command-line use (`juno query ...`,
    /// `--help`, a mistyped flag) runs beside a running Juno as it always has.
    pub(super) fn is_app_launch(args: &[String]) -> bool {
        if matches!(super::request(args), super::Request::Follow(_)) {
            return true;
        }
        crate::cli::Cli::try_parse_from(args).is_ok_and(|cli| !cli.is_headless_required())
    }

    pub(super) enum Claim {
        /// Start, holding this lock and listening on this socket. `None` for a
        /// build that takes no lock, or when locking failed.
        Run(Option<(File, std::path::PathBuf)>),
        HandedOff,
    }

    pub(super) fn claim(dir: &Path, own: BuildKind, launch: &Launch, budget: Duration) -> Claim {
        let others: Vec<BuildKind> = [BuildKind::Release, BuildKind::Branch]
            .into_iter()
            .filter(|kind| *kind != own)
            .filter(|kind| {
                kind.key()
                    .is_some_and(|key| is_locked(&lock_path(dir, key)))
            })
            .collect();
        let Some(key) = own.key() else {
            log_beside(decide(own, &others));
            return Claim::Run(None);
        };
        let socket = dir.join(format!("{key}.sock"));
        let deadline = Instant::now() + budget;
        loop {
            let lock = match try_lock(&lock_path(dir, key)) {
                Ok(lock) => lock,
                Err(e) => {
                    warn!("[SingleInstance] Cannot lock ({e}); starting anyway");
                    return Claim::Run(None);
                }
            };
            let mut running = others.clone();
            if lock.is_none() {
                running.push(own);
            }
            let decision = decide(own, &running);
            if decision == Decision::HandOff {
                if hand_off(&socket, launch) {
                    info!("[SingleInstance] Another copy of Juno is running; handed this launch to it");
                    return Claim::HandedOff;
                }
                if Instant::now() >= deadline {
                    warn!(
                        "[SingleInstance] Another copy of Juno is not answering; starting anyway"
                    );
                    return Claim::Run(None);
                }
                std::thread::sleep(RETRY_EVERY);
                continue;
            }
            log_beside(decision);
            return Claim::Run(lock.map(|lock| (lock, socket)));
        }
    }

    fn log_beside(decision: Decision) {
        if decision
            == (Decision::Run {
                beside_another: true,
            })
        {
            info!("[SingleInstance] Another copy of Juno is running beside this one");
        }
    }

    fn lock_path(dir: &Path, key: &str) -> std::path::PathBuf {
        dir.join(format!("{key}.lock"))
    }

    fn flock(file: &File, operation: libc::c_int) -> io::Result<bool> {
        // SAFETY: the descriptor belongs to `file`, which outlives the call.
        if unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::WouldBlock {
            Ok(false)
        } else {
            Err(error)
        }
    }

    /// `Ok(None)`: someone else holds it.
    fn try_lock(path: &Path) -> io::Result<Option<File>> {
        // std opens close-on-exec, so processes Juno spawns do not keep the lock.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Ok(flock(&file, libc::LOCK_EX)?.then_some(file))
    }

    /// Look without taking: a shared lock, dropped on return. A copy of that
    /// kind starting in the same instant can miss its lock once; it retries.
    fn is_locked(path: &Path) -> bool {
        File::open(path).is_ok_and(|file| matches!(flock(&file, libc::LOCK_SH), Ok(false)))
    }

    /// Whether the running copy took the launch.
    fn hand_off(socket: &Path, launch: &Launch) -> bool {
        let exchange = || -> io::Result<String> {
            let mut stream = UnixStream::connect(socket)?;
            stream.set_read_timeout(Some(IO_TIMEOUT))?;
            stream.set_write_timeout(Some(IO_TIMEOUT))?;
            stream.write_all(&serde_json::to_vec(launch)?)?;
            stream.shutdown(Shutdown::Write)?;
            let mut reply = String::new();
            stream.read_to_string(&mut reply)?;
            Ok(reply)
        };
        exchange().is_ok_and(|reply| reply == ACCEPTED)
    }

    /// Take later launches on a thread of their own: it has to answer while the
    /// app is still being built.
    pub(super) fn listen(
        socket: &Path,
        quitting: &'static AtomicBool,
        deliver: impl Fn(Launch) + Send + 'static,
    ) -> io::Result<()> {
        // Only the lock holder gets here, so a socket left behind is dead.
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket)?;
        std::thread::Builder::new()
            .name("juno-single-instance".into())
            .spawn(move || {
                for connection in listener.incoming() {
                    let served = connection.and_then(|stream| serve(stream, quitting, &deliver));
                    if let Err(e) = served {
                        warn!("[SingleInstance] A later launch could not be read: {e}");
                        std::thread::sleep(RETRY_EVERY);
                    }
                }
            })?;
        Ok(())
    }

    fn serve(
        mut stream: UnixStream,
        quitting: &AtomicBool,
        deliver: &impl Fn(Launch),
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let mut message = Vec::new();
        (&mut stream).take(MAX_MESSAGE).read_to_end(&mut message)?;
        let launch: Launch = serde_json::from_slice(&message)?;
        match answer(quitting.load(Ordering::SeqCst), std::process::id(), &launch) {
            Answer::Accept => {
                stream.write_all(ACCEPTED.as_bytes())?;
                drop(stream);
                deliver(launch);
            }
            Answer::Wait => stream.write_all(WAIT.as_bytes())?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use BuildKind::{Branch, Dev, Release};

    const ALONE: Decision = Decision::Run {
        beside_another: false,
    };
    const BESIDE: Decision = Decision::Run {
        beside_another: true,
    };

    fn launch(parent_pid: u32, args: &[&str]) -> Launch {
        Launch {
            parent_pid,
            args: args.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn release_beside_release_hands_off() {
        assert_eq!(decide(Release, &[Release]), Decision::HandOff);
        assert_eq!(decide(Release, &[Branch, Release]), Decision::HandOff);
    }

    #[test]
    fn branch_and_release_run_beside_each_other() {
        assert_eq!(decide(Branch, &[Release]), BESIDE);
        assert_eq!(decide(Release, &[Branch]), BESIDE);
        assert_eq!(decide(Branch, &[Branch]), Decision::HandOff);
        assert_ne!(Branch.key(), Release.key());
    }

    #[test]
    fn nothing_running_starts_quietly() {
        assert_eq!(decide(Release, &[]), ALONE);
        assert_eq!(decide(Branch, &[]), ALONE);
    }

    #[test]
    fn a_debug_build_always_starts() {
        assert_eq!(Dev.key(), None);
        assert_eq!(decide(Dev, &[Release, Branch]), BESIDE);
    }

    #[test]
    fn a_relaunch_or_a_quitting_copy_says_wait() {
        let person = launch(1, &["juno"]);
        assert_eq!(answer(false, 500, &person), Answer::Accept);
        assert_eq!(answer(true, 500, &person), Answer::Wait);
        assert_eq!(answer(false, 500, &launch(500, &["juno"])), Answer::Wait);
    }

    #[test]
    fn a_launch_with_a_link_follows_it() {
        let args = launch(1, &["/Applications/Juno", "juno://settings/voice"]).args;
        assert_eq!(
            request(&args),
            Request::Follow(vec!["juno://settings/voice"])
        );
    }

    #[test]
    fn a_plain_or_login_launch_comes_forward() {
        assert_eq!(request(&launch(1, &["juno"]).args), Request::ComeForward);
        assert_eq!(
            request(&launch(1, &["juno", "https://example.com"]).args),
            Request::ComeForward
        );
        assert_eq!(request(&[]), Request::ComeForward);
    }

    #[test]
    fn launches_are_held_until_there_is_a_window() {
        let mut inbox: Inbox<u8> = Inbox::new();
        let early = launch(1, &["juno"]);
        assert_eq!(inbox.receive(early.clone()), None);
        assert_eq!(inbox.open(7), vec![early.clone()]);
        assert_eq!(inbox.receive(early.clone()), Some((7, early)));
        assert!(inbox.open(7).is_empty());
    }

    /// `quitting()` is never undone, which is only sound while nothing can
    /// cancel an exit. If code starts calling `prevent_exit`, it must reset the
    /// marker too, and this test is where that is noticed. Best effort: it scans `src/` for one-line calls only.
    #[test]
    fn nothing_prevents_an_exit() {
        fn walk(dir: &std::path::Path, hits: &mut Vec<String>) {
            let needle = concat!("prevent", "_exit(");
            for entry in std::fs::read_dir(dir).expect("read_dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, hits);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    for (n, line) in text.lines().enumerate() {
                        if line.contains(needle) && !line.trim_start().starts_with("//") {
                            hits.push(format!("{}:{}", path.display(), n + 1));
                        }
                    }
                }
            }
        }
        let mut hits = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut hits,
        );
        assert!(
            hits.is_empty(),
            "single_instance::quitting() is never undone: {hits:?}"
        );
    }

    #[cfg(unix)]
    mod over_the_socket {
        use std::path::PathBuf;
        use std::sync::mpsc;
        use std::time::Duration;

        use std::sync::atomic::AtomicBool;

        use super::super::unix::{
            claim, ensure_private_dir, is_app_launch, listen, mark_quitting, socket_path_fits,
            Claim, SOCKET_PATH_LIMIT,
        };
        use super::*;

        /// A flag no test sets, so the ones that do not care stay unaffected.
        static NEVER: AtomicBool = AtomicBool::new(false);

        /// Short, because a socket path has about 100 bytes to live in.
        fn scratch(name: &str) -> PathBuf {
            let dir = PathBuf::from(format!("/tmp/juno-si-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            dir
        }

        fn first(dir: &std::path::Path, kind: BuildKind) -> std::fs::File {
            // A budget, not zero: another test forking a process holds a just
            // dropped lock until its `exec`.
            let budget = Duration::from_secs(5);
            match claim(dir, kind, &launch(1, &["juno"]), budget) {
                Claim::Run(Some((lock, _))) => lock,
                _ => panic!("the first {kind:?} copy should take its lock"),
            }
        }

        #[test]
        fn a_second_release_reaches_the_first() {
            let dir = scratch("second");
            let _lock = first(&dir, Release);
            let (sent, received) = mpsc::channel();
            listen(&dir.join("release.sock"), &NEVER, move |l| {
                let _ = sent.send(l);
            })
            .expect("listen");

            let second = launch(1, &["juno", "juno://settings"]);
            assert!(matches!(
                claim(&dir, Release, &second, Duration::from_secs(5)),
                Claim::HandedOff
            ));
            assert_eq!(received.recv_timeout(Duration::from_secs(5)), Ok(second));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_branch_build_starts_beside_a_release() {
            let dir = scratch("beside");
            let _release = first(&dir, Release);
            let _branch = first(&dir, Branch);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_lock_let_go_is_taken_by_the_next_launch() {
            let dir = scratch("freed");
            drop(first(&dir, Release));
            let _again = first(&dir, Release);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_copy_that_never_answers_does_not_block_forever() {
            let dir = scratch("stuck");
            let _lock = first(&dir, Release);
            assert!(matches!(
                claim(&dir, Release, &launch(1, &["juno"]), Duration::ZERO),
                Claim::Run(None)
            ));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_relaunch_is_not_handed_to_the_copy_that_started_it() {
            let dir = scratch("relaunch");
            let _lock = first(&dir, Release);
            let (sent, received) = mpsc::channel();
            listen(&dir.join("release.sock"), &NEVER, move |l| {
                let _ = sent.send(l);
            })
            .expect("listen");

            // This process holds the lock, so it is the "parent": it says wait.
            let relaunch = launch(std::process::id(), &["juno"]);
            assert!(matches!(
                claim(&dir, Release, &relaunch, Duration::from_millis(300)),
                Claim::Run(None)
            ));
            assert!(received.try_recv().is_err());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// LAC-9538: the marker, once set at the start of a quit, makes the
        /// running copy tell an ordinary second launch to wait. Before it was
        /// set the copy answered Accept, the launch exited, and Juno was gone.
        #[test]
        fn a_launch_during_a_quit_waits_instead_of_being_taken() {
            static QUIT: AtomicBool = AtomicBool::new(false);
            let dir = scratch("quit");
            let _lock = first(&dir, Release);
            let (sent, received) = mpsc::channel();
            listen(&dir.join("release.sock"), &QUIT, move |l| {
                let _ = sent.send(l);
            })
            .expect("listen");

            // A person's launch: a foreign parent pid, not a relaunch.
            let person = launch(1, &["juno"]);
            assert!(matches!(
                claim(&dir, Release, &person, Duration::from_millis(300)),
                Claim::HandedOff
            ));
            assert!(received.recv_timeout(Duration::from_secs(5)).is_ok());

            mark_quitting(&QUIT);
            assert!(matches!(
                claim(&dir, Release, &person, Duration::from_millis(300)),
                Claim::Run(None)
            ));
            assert!(received.try_recv().is_err());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// `is_app_launch` and the startup CLI handler (`handle_cli_processing`)
        /// each read the command line. One table, both readers: a flag one treats
        /// as headless or legacy must not be an app launch to the other.
        #[test]
        fn is_app_launch_agrees_with_the_cli_handler() {
            use clap::Parser;
            let table: &[(&[&str], bool)] = &[
                (&["juno"], true),
                (&["juno", "agent", "status"], false),
                (&["juno", "--help"], false),
                (&["juno", "--headless"], false),
                (&["juno", "--check-accessibility"], false),
                (&["juno", "--test-focused-element-ns"], false),
                (&["juno", "--tts-text", "hi"], false),
                (
                    &["juno", "--tts-provider", "say", "--tts-text", "hi"],
                    false,
                ),
                // `--tts-provider` alone fails to parse (it requires `--tts-text`).
                (&["juno", "--tts-provider", "say"], false),
                (&["juno", "--no-such-flag"], false),
            ];
            for (args, expected) in table {
                let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                assert_eq!(is_app_launch(&args), *expected, "is_app_launch {args:?}");
                // What `handle_cli_processing` does with the same line: it
                // continues to the GUI only when neither branch claims it.
                let handler_runs_gui = crate::cli::Cli::try_parse_from(&args)
                    .is_ok_and(|cli| !cli.is_headless() && !cli.has_legacy_flags());
                assert_eq!(handler_runs_gui, *expected, "handler {args:?}");
            }
        }

        #[test]
        fn the_data_dir_is_private() {
            use std::os::unix::fs::PermissionsExt;
            let dir = scratch("mode").join("app");
            assert!(ensure_private_dir(&dir).expect("create").is_none());
            let mode = |p: &std::path::Path| {
                std::fs::metadata(p).expect("meta").permissions().mode() & 0o777
            };
            assert_eq!(mode(&dir), 0o700);
            // An existing, looser dir is tightened.
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            assert!(ensure_private_dir(&dir).expect("again").is_none());
            assert_eq!(mode(&dir), 0o700);
            let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
        }

        #[test]
        fn a_socket_path_over_sun_path_is_caught_and_cannot_bind() {
            let dir = scratch("long");
            let long = dir.join("x".repeat(120)).join("release.sock");
            assert!(!socket_path_fits(&long));
            assert!(socket_path_fits(&dir.join("release.sock")));
            // The real limit and ours agree: a path over it fails to bind.
            std::fs::create_dir_all(long.parent().expect("parent")).ok();
            assert!(listen(&long, &NEVER, |_| {}).is_err());
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn the_socket_path_limit_is_exact() {
            let dir = scratch("edge");
            let at = |len: usize| {
                let name = len - dir.as_os_str().len() - 1;
                dir.join("s".repeat(name))
            };
            let fits = at(SOCKET_PATH_LIMIT);
            assert_eq!(fits.as_os_str().len(), SOCKET_PATH_LIMIT);
            assert!(socket_path_fits(&fits));
            assert!(listen(&fits, &NEVER, |_| {}).is_ok());
            let over = at(SOCKET_PATH_LIMIT + 1);
            assert!(!socket_path_fits(&over));
            assert!(listen(&over, &NEVER, |_| {}).is_err());
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn command_line_use_is_not_an_app_launch() {
            let app = |args: &[&str]| is_app_launch(&launch(1, args).args);
            assert!(app(&["juno"]));
            assert!(app(&["juno", "juno://settings"]));
            assert!(!app(&["juno", "agent", "status"]));
            assert!(!app(&["juno", "--help"]));
            assert!(!app(&["juno", "--check-accessibility"]));
        }
    }
}
