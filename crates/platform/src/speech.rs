//! Explicit, local-only speech playback. Construction never initializes audio or starts speech.
//! Native synthesis and playback live on one cancellable worker, not the UI thread.

use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

#[cfg(any(target_os = "macos", target_os = "linux", test))]
mod unix;
#[cfg(windows)]
mod windows;

pub const MAX_TEXT_BYTES: usize = 1_048_576;
pub const MAX_CHUNKS: usize = 4096;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub language: String,
}

#[derive(Clone, Debug)]
pub struct Chunk {
    /// The 1-based document page, preserved across skipped empty pages.
    pub page: usize,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub voice: Option<String>,
    /// Speech rate multiplier. 1 is the voice's normal rate.
    pub rate: f64,
}

impl Default for Options {
    /// Use the platform default voice at its normal speaking rate.
    fn default() -> Self {
        Self { voice: None, rate: 1.0 }
    }
}

impl Options {
    /// Reject non-finite/out-of-range rates and empty or oversized voice identifiers.
    /// Voice installation is checked by the worker when playback starts.
    pub fn validate(&self) -> Result<(), String> {
        if !self.rate.is_finite() || !(0.5..=2.0).contains(&self.rate) {
            return Err("speech rate must be from 0.5 to 2.0".into());
        }
        if self.voice.as_ref().is_some_and(|v| v.is_empty() || v.len() > 1024) {
            return Err("voice must be a nonempty installed voice id (at most 1024 bytes)".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Preparing,
    Speaking,
    Paused,
    /// Cancellation requested; Idle acknowledges successful backend cleanup.
    Stopping,
    Completed,
    Error,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub state: State,
    pub page: Option<usize>,
    pub chunk: usize,
    pub total_chunks: usize,
    pub voices: Vec<Voice>,
    pub error: Option<String>,
}

/// Backends are constructed and used on the speech worker. Native audio handles may be
/// thread-bound (CoreAudio); only injected backends need Send to reach that worker.
/// Implementations must return promptly so Stop/Drop can cancel preparation and playback.
pub trait Backend {
    /// List installed voice identifiers, display names and language tags without speaking.
    fn voices(&mut self) -> Result<Vec<Voice>, String>;
    /// Begin the supplied text chunk with the selected voice and synthesis rate.
    /// Return promptly so the worker can poll completion and process cancellation.
    fn start(&mut self, text: &str, options: &Options) -> Result<(), String>;
    /// Suspend the current chunk while preserving its playback position.
    fn pause(&mut self) -> Result<(), String>;
    /// Continue the paused chunk from its current playback position.
    fn resume(&mut self) -> Result<(), String>;
    /// Cancel pending synthesis/playback and release resources held by the current chunk.
    fn stop(&mut self) -> Result<(), String>;
    /// True when the current chunk has completely finished playing.
    fn finished(&mut self) -> Result<bool, String>;
}

enum Request {
    Voices,
    Start(Vec<Chunk>, Options, u64),
    Pause,
    Resume,
    Stop(u64),
}

type BackendFactory = fn() -> Result<Box<dyn Backend>, String>;

/// The latest accepted request owns the published snapshot. A queued replacement
/// keeps Preparing until its own worker iteration advances or fails.
#[derive(Default)]
struct SharedStatus {
    value: Status,
    pending_start: bool,
    // A replacement worker can discover voices, but cannot acknowledge the old playback.
    retired_playback: bool,
}

/// Serializes a backend operation that can start sound/synthesis with adoption of revocations.
/// The UI never waits for the worker's gate: an arriving request publishes its new epoch
/// and, if an operation is admitted already, its revocation remains pending until that call
/// returns. Only the worker acknowledges successful backend cleanup as Idle. A subsequent
/// operation cannot be admitted under the old epoch, including polling that can start sound.
#[derive(Default)]
struct PlaybackGate {
    requested: AtomicU64,
    admitted: Mutex<u64>,
}

impl PlaybackGate {
    /// The latest requested epoch also owns the asynchronous status snapshot.
    fn requested(&self) -> u64 {
        self.requested.load(Ordering::Acquire)
    }

    /// Request revocation without waiting on native/injected backend code. The gate's
    /// authoritative epoch cannot change during an admitted operation. If busy, the
    /// worker adopts this request before admitting another operation.
    fn request(&self, epoch: u64) {
        self.requested.store(epoch, Ordering::Release);
        if let Ok(mut admitted) = self.admitted.try_lock() {
            *admitted = epoch;
        }
    }

    /// Check and admit an operation at a serialized boundary, not a check followed by
    /// an unguarded call. Do not hold the frontend status mutex while calling the backend.
    /// None means no current result (not admitted, or a revocation arrived in flight).
    fn with_current<T>(&self, epoch: u64, operation: impl FnOnce() -> Result<T, String>) -> Result<Option<T>, String> {
        // A panicking backend can poison this lock. The replacement worker
        // rebuilds the entire protected value from the authoritative request.
        let mut admitted = self.admitted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *admitted = self.requested();
        self.admitted.clear_poison();
        if *admitted != epoch {
            return Ok(None);
        }
        let result = operation();
        // A request received during the admitted call is pending until here. The
        // worker cancels its resources before publishing Idle or admitting more work.
        *admitted = self.requested();
        result.map(|value| (*admitted == epoch).then_some(value))
    }
}

/// Keep native construction repeatable without substituting a host's one-shot injected backend.
enum BackendSource {
    Native(BackendFactory),
    Injected(Option<Box<dyn Backend + Send>>),
}

/// One player per frontend session. The bounded command queue prevents repeated callers from
/// accumulating unbounded PDF text. Dropping the player disconnects and stops its worker.
pub struct Player {
    sender: Option<mpsc::SyncSender<Request>>,
    status: Arc<Mutex<SharedStatus>>,
    backend: BackendSource,
    available: bool,
    gate: Arc<PlaybackGate>,
}

impl Default for Player {
    /// Construct an idle player without initializing its worker or an audio device.
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    /// Construct an idle session player without starting a worker, discovering voices or opening audio.
    pub fn new() -> Self {
        Self {
            sender: None,
            status: Arc::new(Mutex::new(SharedStatus::default())),
            backend: BackendSource::Native(native_backend),
            available: Self::supported(),
            gate: Arc::new(PlaybackGate::default()),
        }
    }

    /// Inject a backend for deterministic tests and hosts with their own speech service.
    pub fn with_backend(backend: Box<dyn Backend + Send>) -> Self {
        let mut player = Self::new();
        player.backend = BackendSource::Injected(Some(backend));
        player.available = true;
        player
    }

    /// Report whether this build targets Windows, macOS or Linux; no device/voice probe is performed.
    pub fn supported() -> bool {
        cfg!(any(windows, target_os = "macos", target_os = "linux"))
    }

    /// Report whether native playback is supported or an injected backend was supplied.
    pub fn available(&self) -> bool {
        self.available
    }

    /// Clone the latest worker snapshot; report an error state if its mutex is poisoned.
    pub fn status(&self) -> Status {
        self.status.lock().map_or_else(
            |_| Status { state: State::Error, error: Some("speech worker state is unavailable".into()), ..Status::default() },
            |s| s.value.clone(),
        )
    }

    /// Enqueue without blocking, retrying a disconnected native worker once.
    /// An injected backend is one-shot and must never be replaced by a native audio service.
    fn send(&mut self, mut request: Request) -> Result<(), String> {
        if !self.available {
            return Err("Read out loud requires Windows, macOS or Linux with local speech voices".into());
        }
        for _ in 0..2 {
            if self.sender.is_none() {
                let (backend, factory) = match &mut self.backend {
                    BackendSource::Native(factory) => (None, *factory),
                    BackendSource::Injected(backend) => (
                        Some(backend.take().ok_or("the injected speech backend has stopped; supply a new backend")?),
                        native_backend as BackendFactory,
                    ),
                };
                let (tx, rx) = mpsc::sync_channel(4);
                let status = self.status.clone();
                let gate = self.gate.clone();
                std::thread::Builder::new()
                    .name("pdfcraft-speech".into())
                    .spawn(move || {
                        // Keep the receiver alive across unwinding. Retire it and publish
                        // the terminal status under the same lock used to accept Start.
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&rx, &status, backend, &gate, factory)));
                        let error = match result {
                            Ok(Ok(())) => return,
                            Ok(Err(message)) => message,
                            Err(_) => "the speech worker stopped unexpectedly".into(),
                        };
                        if let Ok(mut snapshot) = status.lock() {
                            drop(rx);
                            if snapshot.retired_playback {
                                return;
                            }
                            snapshot.retired_playback = snapshot.value.total_chunks != 0 || snapshot.value.state == State::Stopping;
                            snapshot.pending_start = false;
                            snapshot.value.state = State::Error;
                            snapshot.value.error = Some(error);
                        }
                    })
                    .map_err(|e| format!("could not start the speech worker: {e}"))?;
                self.sender = Some(tx);
            }
            match self.sender.as_ref().ok_or("speech worker is unavailable")?.try_send(request) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(_)) => return Err("speech is busy; retry after checking read_aloud_status".into()),
                Err(mpsc::TrySendError::Disconnected(returned)) => {
                    if matches!(&self.backend, BackendSource::Injected(_)) {
                        return Err("the injected speech backend has stopped; supply a new backend".into());
                    }
                    self.sender = None;
                    if matches!(returned, Request::Pause | Request::Resume) {
                        return Ok(());
                    }
                    request = returned;
                }
            }
        }
        Err("speech worker has stopped; retry after checking read_aloud_status".into())
    }

    /// Queue installed-voice discovery; results and errors are published through `status`.
    pub fn refresh_voices(&mut self) -> Result<(), String> {
        self.send(Request::Voices)
    }

    /// Queue 1–4096 nonempty chunks, each at most 4096 bytes and at most 1 MiB in total.
    /// Reject invalid options/text before creating a worker; accepted playback is asynchronous.
    pub fn start(&mut self, chunks: Vec<Chunk>, options: Options) -> Result<(), String> {
        options.validate()?;
        let bytes = chunks.iter().try_fold(0usize, |n, c| n.checked_add(c.text.len())).ok_or("speech text is too large")?;
        if chunks.is_empty()
            || chunks.len() > MAX_CHUNKS
            || bytes > MAX_TEXT_BYTES
            || chunks.iter().any(|c| c.page == 0 || c.text.trim().is_empty() || c.text.len() > 4096)
        {
            return Err("speech needs 1–4096 nonempty chunks, at most 4096 bytes each and 1 MiB total".into());
        }
        let count = chunks.len();
        let shared = self.status.clone();
        let mut status = shared.lock().map_err(|_| "speech worker state is unavailable")?;
        let next = self.gate.requested().wrapping_add(1);
        self.send(Request::Start(chunks, options, next))?;
        // Acceptance disallows more operations from the old request. If one is
        // admitted/in flight, it is cleaned up before the replacement progresses.
        // The worker takes this status lock before consuming the new command.
        self.gate.request(next);
        status.retired_playback = false;
        status.pending_start = true;
        status.value.state = State::Preparing;
        status.value.page = None;
        status.value.chunk = 0;
        status.value.total_chunks = count;
        status.value.error = None;
        Ok(())
    }

    /// Queue a pause request; poll status to observe the resulting playback state.
    /// An uninitialized player remains idle without creating a worker or opening audio.
    pub fn pause(&mut self) -> Result<(), String> {
        // No speech service exists yet, so an inactive control must not initialize one.
        if self.sender.is_none() {
            return Ok(());
        }
        self.send(Request::Pause)
    }
    /// Queue a resume request without restarting the current chunk.
    /// An uninitialized player remains idle without creating a worker or opening audio.
    pub fn resume(&mut self) -> Result<(), String> {
        // No speech service exists yet, so an inactive control must not initialize one.
        if self.sender.is_none() {
            return Ok(());
        }
        self.send(Request::Resume)
    }
    /// Invalidate queued starts and request cancellation, even when the command queue is full.
    /// Stopping an uninitialized or already disconnected player is a harmless no-op.
    pub fn stop(&mut self) -> Result<(), String> {
        // No audio has ever been initialized: stopping is a harmless no-op.
        if self.sender.is_none() {
            return Ok(());
        }
        // Cancellation bypasses a full queue and invalidates every already queued start.
        let shared = self.status.clone();
        let status = shared.lock();
        let next = self.gate.requested().wrapping_add(1);
        self.gate.request(next);
        let Ok(mut status) = status else {
            // Fail closed even if status storage is unavailable. Wake a waiting
            // worker so it observes the unusable status and releases its backend.
            if let Some(sender) = &self.sender {
                let _ = sender.try_send(Request::Stop(next));
            }
            return Err("speech worker state is unavailable".into());
        };
        if status.retired_playback {
            return Ok(());
        }
        if let Some(sender) = &self.sender {
            match sender.try_send(Request::Stop(next)) {
                Ok(()) | Err(mpsc::TrySendError::Full(_)) => {
                    status.pending_start = false;
                    status.value.state = State::Stopping;
                    status.value.error = None;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    // A retired worker cannot confirm cleanup. Keep its terminal
                    // error visible through retries, including implicit edit stops.
                    self.sender = None;
                }
            }
        }
        Ok(())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // Channel disconnection drains buffered commands. Revoke their authority
        // before closing the channel, so a dropped session cannot start text.
        self.gate.request(self.gate.requested().wrapping_add(1));
        self.sender.take();
    }
}

/// Own the backend on one worker, sequence chunks and honor generation-based cancellation.
/// Publish asynchronous state/errors and stop the backend when the command channel disconnects.
fn run(
    rx: &mpsc::Receiver<Request>,
    status: &Mutex<SharedStatus>,
    injected: Option<Box<dyn Backend + Send>>,
    gate: &PlaybackGate,
    factory: BackendFactory,
) -> Result<(), String> {
    let mut backend = injected.map(|b| Ok(b as Box<dyn Backend>)).unwrap_or_else(factory)?;
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut options = Options::default();
    let mut index: usize = 0;
    let mut state = State::Idle;
    let mut current_generation = gate.requested();
    let mut finished_while_paused = false;
    loop {
        let request = if matches!(state, State::Preparing | State::Speaking | State::Paused) {
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(r) => Some(r),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(r) => Some(r),
                Err(_) => break,
            }
        };
        // Pair with the acceptance lock in Player::start/stop. A queued Start
        // cannot be consumed before its generation and Preparing state exist.
        let accepted = match status.lock() {
            Ok(_snapshot) => gate.requested(),
            Err(_) => break,
        };
        let started = matches!(&request, Some(Request::Start(_, _, request_generation)) if *request_generation == accepted);
        let mut voices = None;
        let result = (|| -> Result<(), String> {
            if current_generation != accepted {
                backend.stop()?;
                chunks.clear();
                index = 0;
                state = State::Idle;
                finished_while_paused = false;
                current_generation = accepted;
            }
            // Stop/Drop or another accepted replacement may arrive during a
            // backend call. Recheck before any operation that can start audio.
            if gate.requested() != accepted {
                return Ok(());
            }
            match request {
                Some(Request::Voices) => {
                    voices = Some(backend.voices()?);
                }
                Some(Request::Start(new, opts, request_generation)) if request_generation == accepted => {
                    let installed = backend.voices()?;
                    if gate.requested() != accepted {
                        return Ok(());
                    }
                    if opts.voice.as_ref().is_some_and(|id| !installed.iter().any(|v| &v.id == id)) {
                        return Err("the selected voice is not installed".into());
                    }
                    backend.stop()?;
                    if gate.requested() != accepted {
                        return Ok(());
                    }
                    chunks = new;
                    options = opts;
                    index = 0;
                    finished_while_paused = false;
                    if gate.with_current(accepted, || backend.start(&chunks.first().ok_or("no speech text")?.text, &options))?.is_none() {
                        return Ok(());
                    }
                    state = State::Speaking;
                    voices = Some(installed);
                }
                Some(Request::Pause) if state == State::Speaking => {
                    backend.pause()?;
                    state = State::Paused;
                }
                Some(Request::Resume) if state == State::Paused => {
                    if !finished_while_paused && gate.with_current(accepted, || backend.resume())?.is_none() {
                        return Ok(());
                    }
                    state = State::Speaking;
                }
                Some(Request::Stop(request_generation)) if request_generation == accepted => {
                    if state != State::Idle {
                        backend.stop()?;
                    }
                    chunks.clear();
                    index = 0;
                    finished_while_paused = false;
                    state = State::Idle;
                }
                _ => {}
            }
            if gate.requested() != accepted {
                return Ok(());
            }
            // Poll a paused synthesis as well, so backend deadlines and output
            // limits remain active. A completed chunk waits for Resume.
            if matches!(state, State::Speaking | State::Paused) {
                // Both native backends can begin audible playback in finished(),
                // so polling, Resume and initial/next synthesis share this gate.
                let Some(finished) = gate.with_current(accepted, || backend.finished())? else { return Ok(()) };
                let finished = finished || finished_while_paused;
                finished_while_paused = finished && state == State::Paused;
                if finished && state == State::Speaking {
                    index = index.saturating_add(1);
                    if let Some(chunk) = chunks.get(index) {
                        if gate.with_current(accepted, || backend.start(&chunk.text, &options))?.is_none() {
                            return Ok(());
                        }
                    } else {
                        backend.stop()?;
                        state = State::Completed;
                    }
                }
            }
            Ok(())
        })();
        let result = if result.is_ok() && gate.requested() != accepted {
            // Cancel an admitted operation as soon as it returns, before receiving
            // another command (or publishing any completion from the old request).
            // Stop/Drop can arrive even if the bounded command channel is full.
            let stopped = backend.stop();
            chunks.clear();
            index = 0;
            finished_while_paused = false;
            state = State::Idle;
            current_generation = gate.requested();
            stopped
        } else {
            result
        };
        let mut stop_failed = false;
        let error = result.err();
        if error.is_some() {
            stop_failed = backend.stop().is_err();
            chunks.clear();
            index = 0;
            finished_while_paused = false;
            state = State::Error;
        }
        if stop_failed {
            // The queue is about to disconnect. No pending request can run.
            return Err(error.unwrap_or_else(|| "the speech backend stopped unexpectedly".into()));
        }
        if let Ok(mut s) = status.lock()
            && gate.requested() == accepted
        {
            if let Some(installed) = voices {
                s.value.voices = installed;
                if !s.retired_playback {
                    s.value.error = None;
                }
            }
            // Old completions or control events cannot replace Preparing for
            // a newer, accepted request before that request has been consumed.
            if !s.retired_playback && (!s.pending_start || started) {
                s.pending_start = false;
                s.value.state = state;
                s.value.page = chunks.get(index).map(|c| c.page);
                s.value.chunk = index;
                s.value.total_chunks = chunks.len();
                if let Some(error) = error {
                    s.value.error = Some(error);
                }
            }
        }
    }
    backend.stop()
}

/// Create the WinRT backend on the speech worker thread.
#[cfg(windows)]
fn native_backend() -> Result<Box<dyn Backend>, String> {
    Ok(Box::new(windows::WindowsSpeech::new()?))
}

/// Create the local macOS/Linux backend on the speech worker thread.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn native_backend() -> Result<Box<dyn Backend>, String> {
    Ok(Box::new(unix::UnixSpeech::new()?))
}

/// Return an explicit unsupported-platform error without initializing audio.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn native_backend() -> Result<Box<dyn Backend>, String> {
    Err("Read out loud requires Windows, macOS or Linux with local speech voices; FreeBSD and web playback are not supported yet".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    struct Fake {
        log: Arc<Mutex<Vec<String>>>,
        done: Arc<AtomicBool>,
        fail_start: bool,
        panic_on_start: bool,
    }
    impl Backend for Fake {
        /// Return the single synthetic voice used by worker-state tests.
        fn voices(&mut self) -> Result<Vec<Voice>, String> {
            Ok(vec![Voice { id: "fake".into(), name: "Test".into(), language: "en".into() }])
        }
        /// Record a synthetic chunk, or return the injected start failure without producing audio.
        fn start(&mut self, text: &str, _: &Options) -> Result<(), String> {
            assert!(!self.panic_on_start, "synthetic backend panic");
            if self.fail_start {
                return Err("synthetic audio failure".into());
            }
            self.log.lock().unwrap().push(text.into());
            Ok(())
        }
        /// Record a pause request in the fake backend log.
        fn pause(&mut self) -> Result<(), String> {
            self.log.lock().unwrap().push("pause".into());
            Ok(())
        }
        /// Record a resume request in the fake backend log.
        fn resume(&mut self) -> Result<(), String> {
            self.log.lock().unwrap().push("resume".into());
            Ok(())
        }
        /// Record a stop request in the fake backend log.
        fn stop(&mut self) -> Result<(), String> {
            self.log.lock().unwrap().push("stop".into());
            Ok(())
        }
        /// Consume the fake completion flag so each signal advances at most one chunk.
        fn finished(&mut self) -> Result<bool, String> {
            Ok(self.done.swap(false, Ordering::Relaxed))
        }
    }
    /// Wait at most three seconds for a worker-state transition in deterministic tests.
    fn wait(player: &Player, state: State) {
        let until = Instant::now() + Duration::from_secs(3);
        while player.status().state != state {
            assert!(Instant::now() < until, "expected {state:?}, got {:?}", player.status());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// Build a player with shared fake playback logs, completion flags and optional start failure.
    fn setup(fail_start: bool) -> (Player, Arc<Mutex<Vec<String>>>, Arc<AtomicBool>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        (Player::with_backend(Box::new(Fake { log: log.clone(), done: done.clone(), fail_start, panic_on_start: false })), log, done)
    }
    /// Create synthetic text associated with a 1-based source page.
    fn chunk(page: usize, text: &str) -> Chunk {
        Chunk { page, text: text.into() }
    }

    /// Simulate an unavailable native engine without starting an OS speech service.
    fn missing_native_backend() -> Result<Box<dyn Backend>, String> {
        Err("synthetic missing local speech engine".into())
    }

    /// Simulate an installed native engine with the same silent backend used by worker tests.
    fn restored_native_backend() -> Result<Box<dyn Backend>, String> {
        Ok(Box::new(Fake { log: Default::default(), done: Default::default(), fail_start: false, panic_on_start: false }))
    }

    /// Wait for the failed constructor's worker to actually disconnect, rather than racing status.
    fn wait_for_disconnect(player: &Player) {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if matches!(player.sender.as_ref().unwrap().try_send(Request::Voices), Err(mpsc::TrySendError::Disconnected(_))) {
                return;
            }
            assert!(Instant::now() < until, "failed worker must disconnect");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Idle controls must not construct a missing native backend or consume an injected one.
    #[test]
    fn inactive_pause_and_resume_do_not_initialize_the_worker() {
        for pause in [true, false] {
            let mut native = Player::new();
            native.available = true;
            native.backend = BackendSource::Native(missing_native_backend);
            let (injected, log, _) = setup(false);
            for mut player in [native, injected] {
                if pause {
                    player.pause().unwrap();
                } else {
                    player.resume().unwrap();
                }
                assert!(player.sender.is_none(), "inactive controls must not start the worker");
                assert_eq!(player.status().state, State::Idle);
                assert!(player.status().error.is_none());
                if let BackendSource::Injected(backend) = &player.backend {
                    assert!(backend.is_some(), "the injected backend must remain unused");
                }
            }
            assert!(log.lock().unwrap().is_empty());
        }
    }

    /// A native backend panic must not disable later playback on the same player.
    #[test]
    fn native_worker_recovers_after_a_panic_during_playback() {
        let mut player = Player::new();
        player.available = true;
        player.backend = BackendSource::Native(|| {
            Ok(Box::new(Fake { log: Default::default(), done: Default::default(), fail_start: false, panic_on_start: true }))
        });
        player.start(vec![chunk(1, "first")], Options::default()).unwrap();
        wait(&player, State::Error);
        assert_eq!(player.status().error.as_deref(), Some("the speech worker stopped unexpectedly"));
        assert!(matches!(player.sender.as_ref().unwrap().try_send(Request::Voices), Err(mpsc::TrySendError::Disconnected(_))));
        player.backend = BackendSource::Native(restored_native_backend);
        player.pause().unwrap();
        player.resume().unwrap();
        player.refresh_voices().unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while player.status().voices.is_empty() {
            assert!(Instant::now() < until, "the fresh worker must answer discovery");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(player.status().state, State::Error);
        player.stop().unwrap();
        assert_eq!(player.status().state, State::Error);
        assert_eq!(player.status().error.as_deref(), Some("the speech worker stopped unexpectedly"));
        player.start(vec![chunk(1, "retry")], Options::default()).unwrap();
        wait(&player, State::Speaking);
        assert!(player.status().error.is_none());
    }

    /// Both discovery and playback can retry after the local engine becomes available.
    #[test]
    fn native_worker_restarts_for_voice_and_start_requests_after_initialization_failure() {
        for start in [false, true] {
            let mut player = Player::new();
            player.available = true;
            player.backend = BackendSource::Native(missing_native_backend);
            let _ = player.refresh_voices();
            wait(&player, State::Error);
            wait_for_disconnect(&player);
            player.backend = BackendSource::Native(restored_native_backend);
            if start {
                player.start(vec![chunk(1, "recovered")], Options::default()).unwrap();
                wait(&player, State::Speaking);
            } else {
                player.refresh_voices().unwrap();
                wait(&player, State::Idle);
            }
            assert!(player.status().error.is_none());
            assert_eq!(player.status().voices.first().unwrap().id, "fake");
        }
    }

    /// Verify lazy initialization, voice discovery, chunk sequencing and position-preserving controls.
    #[test]
    fn speech_is_opt_in_and_pause_resume_preserves_the_current_chunk() {
        let (mut p, log, done) = setup(false);
        assert!(log.lock().unwrap().is_empty());
        p.stop().unwrap();
        assert!(log.lock().unwrap().is_empty());
        p.start(vec![chunk(2, "first"), chunk(4, "second")], Options::default()).unwrap();
        wait(&p, State::Speaking);
        assert_eq!(p.status().page, Some(2));
        p.pause().unwrap();
        wait(&p, State::Paused);
        done.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(p.status().page, Some(2));
        p.resume().unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while p.status().page != Some(4) {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(log.lock().unwrap().iter().filter(|s| s.as_str() == "first").count(), 1, "resume must not repeat the current text");
        done.store(true, Ordering::Relaxed);
        wait(&p, State::Completed);
        assert_eq!(p.status().chunk, 2);
        p.start(vec![chunk(1, "again")], Options::default()).unwrap();
        wait(&p, State::Speaking);
        p.stop().unwrap();
        wait(&p, State::Idle);
    }

    /// Verify invalid rates, voices and text budgets fail before any backend call.
    #[test]
    fn bad_input_never_initializes_the_backend() {
        let (mut p, log, _) = setup(false);
        for options in
            [Options { rate: f64::NAN, voice: None }, Options { rate: 3.0, voice: None }, Options { rate: 1.0, voice: Some(String::new()) }]
        {
            assert!(p.start(vec![chunk(1, "text")], options).is_err());
        }
        for chunks in [
            vec![],
            vec![chunk(0, "text")],
            vec![chunk(1, " ")],
            vec![chunk(1, &"x".repeat(4097))],
            vec![chunk(1, "text"); MAX_CHUNKS + 1],
            vec![chunk(1, &"x".repeat(4096)); 257],
        ] {
            assert!(p.start(chunks, Options::default()).is_err());
        }
        assert!(log.lock().unwrap().is_empty());
    }

    /// Verify unknown voices and backend start failures reach status as errors without playback.
    #[test]
    fn missing_voice_and_audio_failure_are_reported_without_speech() {
        let (mut p, log, _) = setup(false);
        p.start(vec![chunk(1, "text")], Options { voice: Some("missing".into()), rate: 1.0 }).unwrap();
        wait(&p, State::Error);
        assert!(p.status().error.unwrap().contains("not installed"));
        assert!(!log.lock().unwrap().iter().any(|s| s == "text"));
        let (mut p, _, _) = setup(true);
        p.start(vec![chunk(1, "text")], Options::default()).unwrap();
        wait(&p, State::Error);
        assert_eq!(p.status().error.as_deref(), Some("synthetic audio failure"));
    }

    /// Verify dropping a player disconnects its worker and stops active or paused playback.
    #[test]
    fn drop_stops_active_or_paused_audio() {
        for paused in [false, true] {
            let (mut p, log, _) = setup(false);
            p.start(vec![chunk(1, "text")], Options::default()).unwrap();
            wait(&p, State::Speaking);
            if paused {
                p.pause().unwrap();
                wait(&p, State::Paused);
            }
            let before = log.lock().unwrap().iter().filter(|s| s.as_str() == "stop").count();
            drop(p);
            let until = Instant::now() + Duration::from_secs(3);
            while log.lock().unwrap().iter().filter(|s| s.as_str() == "stop").count() == before {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Verify generation-based Stop cancels queued starts even when the request queue is saturated.
    #[test]
    fn stop_cancels_queued_starts_even_when_the_queue_is_full() {
        let (mut p, log, _) = setup(false);
        for i in 0..50 {
            let _ = p.start(vec![chunk(1, &format!("queued {i}"))], Options::default());
        }
        p.stop().unwrap();
        wait(&p, State::Idle);
        let before = log.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(log.lock().unwrap().len(), before, "stale queued starts cannot restart stopped audio");
    }

    /// A failed native Stop must release the backend instead of stranding active audio.
    #[test]
    fn failed_stop_drops_the_backend_and_discards_queued_audio() {
        struct FailingStop {
            active: bool,
            dropped: Arc<AtomicBool>,
        }
        impl Backend for FailingStop {
            /// Return an empty synthetic voice list.
            fn voices(&mut self) -> Result<Vec<Voice>, String> {
                Ok(Vec::new())
            }
            /// Mark the synthetic device active without emitting audio.
            fn start(&mut self, _: &str, _: &Options) -> Result<(), String> {
                self.active = true;
                Ok(())
            }
            /// Accept an unused pause request.
            fn pause(&mut self) -> Result<(), String> {
                Ok(())
            }
            /// Accept an unused resume request.
            fn resume(&mut self) -> Result<(), String> {
                Ok(())
            }
            /// Fail every Stop while the synthetic device remains active.
            fn stop(&mut self) -> Result<(), String> {
                if self.active { Err("synthetic native Stop failure".into()) } else { Ok(()) }
            }
            /// Keep the current chunk active until the worker releases it.
            fn finished(&mut self) -> Result<bool, String> {
                Ok(false)
            }
        }
        impl Drop for FailingStop {
            /// Record destruction of the worker-owned audio handles.
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Relaxed);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let mut player = Player::with_backend(Box::new(FailingStop { active: false, dropped: dropped.clone() }));
        player.start(vec![chunk(1, "current"), chunk(2, "must not start")], Options::default()).unwrap();
        wait(&player, State::Speaking);
        player.stop().unwrap();
        wait(&player, State::Error);
        let until = Instant::now() + Duration::from_secs(3);
        while !dropped.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(dropped.load(Ordering::Relaxed), "failed cancellation must destroy the native audio handles");
        assert!(player.status().error.unwrap().contains("Stop failure"));
        wait_for_disconnect(&player);
        let error = player.refresh_voices().unwrap_err();
        assert!(error.contains("injected"), "an injected worker must not become native: {error}");
        for _ in 0..2 {
            player.stop().unwrap();
            assert_eq!(player.status().state, State::Error);
            assert!(player.status().error.unwrap().contains("Stop failure"));
        }
        let error = player.refresh_voices().unwrap_err();
        assert!(error.contains("injected"), "Stop must preserve the backend origin: {error}");
    }

    /// Silent backend with bounded, single-operation rendezvous for lifecycle tests.
    struct Scripted {
        steps: std::collections::VecDeque<&'static str>,
        entered: mpsc::Sender<&'static str>,
        release: mpsc::Receiver<bool>,
        log: Arc<Mutex<Vec<String>>>,
        paused: bool,
        fail_paused: Arc<AtomicBool>,
    }

    impl Scripted {
        fn record(&self, event: &str) {
            self.log.lock().unwrap().push(event.into());
        }
        fn gate(&mut self, event: &'static str) -> Result<bool, String> {
            if self.steps.front() != Some(&event) {
                return Ok(false);
            }
            self.steps.pop_front();
            self.entered.send(event).map_err(|e| e.to_string())?;
            self.release.recv_timeout(Duration::from_secs(3)).map_err(|e| e.to_string())
        }
    }
    impl Backend for Scripted {
        fn voices(&mut self) -> Result<Vec<Voice>, String> {
            self.record("voices");
            self.gate("voices")?;
            Ok(Vec::new())
        }
        fn start(&mut self, text: &str, _: &Options) -> Result<(), String> {
            self.gate("start")?;
            self.record(text);
            Ok(())
        }
        fn pause(&mut self) -> Result<(), String> {
            self.paused = true;
            Ok(())
        }
        fn resume(&mut self) -> Result<(), String> {
            self.paused = false;
            Ok(())
        }
        fn stop(&mut self) -> Result<(), String> {
            self.gate("stop")?;
            self.record("stop");
            self.paused = false;
            Ok(())
        }
        fn finished(&mut self) -> Result<bool, String> {
            self.record("poll");
            if self.paused && self.fail_paused.load(Ordering::Acquire) {
                return Err("synthetic paused synthesis failure".into());
            }
            self.gate("finished")
        }
    }
    impl Drop for Scripted {
        fn drop(&mut self) {
            self.record("dropped");
        }
    }
    struct Script {
        player: Player,
        entered: mpsc::Receiver<&'static str>,
        release: mpsc::Sender<bool>,
        log: Arc<Mutex<Vec<String>>>,
        fail_paused: Arc<AtomicBool>,
    }
    fn scripted(steps: &[&'static str]) -> Script {
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let log = Arc::new(Mutex::new(Vec::new()));
        let fail_paused = Arc::new(AtomicBool::new(false));
        let player = Player::with_backend(Box::new(Scripted {
            steps: steps.iter().copied().collect(),
            entered: entered_tx,
            release: release_rx,
            log: log.clone(),
            paused: false,
            fail_paused: fail_paused.clone(),
        }));
        Script { player, entered, release, log, fail_paused }
    }

    #[test]
    fn stop_revokes_a_start_before_the_next_backend_operation() {
        for stage in ["voices", "finished"] {
            let Script { mut player, entered, release, log, .. } = scripted(&[stage]);
            player.start(vec![chunk(1, "first"), chunk(2, "second")], Options::default()).unwrap();
            assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), stage);
            player.stop().unwrap();
            assert_eq!(player.status().state, State::Stopping);
            release.send(true).unwrap();
            wait(&player, State::Idle);
            let events = log.lock().unwrap();
            assert!(!events.iter().any(|e| e == "second"));
            assert_eq!(events.iter().any(|e| e == "first"), stage == "finished");
        }
    }

    #[test]
    fn paused_synthesis_errors_are_reported_without_advancing_or_resuming() {
        let Script { mut player, log, fail_paused, .. } = scripted(&[]);
        player.start(vec![chunk(1, "first"), chunk(2, "second")], Options::default()).unwrap();
        wait(&player, State::Speaking);
        player.pause().unwrap();
        wait(&player, State::Paused);
        fail_paused.store(true, Ordering::Release);
        wait(&player, State::Error);
        assert_eq!(player.status().error.as_deref(), Some("synthetic paused synthesis failure"));
        assert!(!log.lock().unwrap().iter().any(|e| e == "second"));
    }

    #[test]
    fn accepted_replacement_revokes_old_audio_and_owns_status_before_discovery() {
        let Script { mut player, entered, release, log, .. } = scripted(&["finished", "voices"]);
        player.start(vec![chunk(1, "old")], Options::default()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "finished");
        player.start(vec![chunk(2, "new")], Options::default()).unwrap();
        assert_eq!(player.status().state, State::Preparing);
        assert_eq!(player.status().page, None);
        release.send(true).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "voices");
        assert_eq!(player.status().state, State::Preparing, "the old completion must not replace the new status");
        {
            let events = log.lock().unwrap();
            let old = events.iter().position(|e| e == "old").unwrap();
            let discovery = events.iter().rposition(|e| e == "voices").unwrap();
            assert!(events[old + 1..discovery].iter().any(|e| e == "stop"), "old audio stops before successor discovery");
        }
        release.send(false).unwrap();
        wait(&player, State::Speaking);
        assert_eq!(player.status().page, Some(2));
    }

    #[test]
    fn dropping_the_session_revokes_the_pending_start() {
        let Script { mut player, entered, release, log, .. } = scripted(&["voices"]);
        player.start(vec![chunk(1, "first")], Options::default()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "voices");
        player.start(vec![chunk(2, "second")], Options::default()).unwrap();
        drop(player);
        release.send(false).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if log.lock().unwrap().iter().any(|e| e == "dropped") {
                break;
            }
            assert!(Instant::now() < until, "speech worker did not terminate");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!log.lock().unwrap().iter().any(|e| e == "first" || e == "second"));
    }

    /// Stop returns while an admitted operation is in flight, but acknowledgement
    /// cannot precede actual cleanup or permit another chunk or audio poll.
    #[test]
    fn stop_during_admitted_start_waits_for_backend_cleanup_to_acknowledge() {
        let Script { mut player, entered, release, log, .. } = scripted(&["start", "stop"]);
        player.start(vec![chunk(1, "first"), chunk(2, "second")], Options::default()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "start");
        let (stopped, returned) = mpsc::channel();
        std::thread::spawn(move || {
            player.stop().unwrap();
            stopped.send(player).unwrap();
        });
        let player = returned.recv_timeout(Duration::from_secs(1)).expect("the control/UI must not wait for backend start");
        assert_eq!(format!("{:?}", player.status().state), "Stopping", "Stop is not acknowledged while start is in flight");
        release.send(false).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "stop");
        assert_eq!(format!("{:?}", player.status().state), "Stopping", "Stop is not acknowledged while cleanup is in flight");
        release.send(false).unwrap();
        wait(&player, State::Idle);
        let events = log.lock().unwrap();
        assert!(events.iter().any(|e| e == "first"));
        assert!(!events.iter().any(|e| e == "poll" || e == "second"));
    }

    /// A request which wins before admission prevents either synthesis or a sound-starting poll.
    #[test]
    fn revocation_wins_the_serialized_gate_before_admission() {
        let gate = PlaybackGate::default();
        gate.request(1);
        gate.request(2);
        let called = std::cell::Cell::new(false);
        assert_eq!(
            gate.with_current(1, || {
                called.set(true);
                Ok(())
            })
            .unwrap(),
            None
        );
        assert!(!called.get());
        assert_eq!(
            gate.with_current(2, || {
                called.set(true);
                Ok(())
            })
            .unwrap(),
            Some(())
        );
        assert!(called.get());
    }

    /// The same gate protects later chunks: Stop never permits a third chunk
    /// or a poll that could play the already admitted second synthesis.
    #[test]
    fn cancellation_of_admitted_next_chunk_stops_before_another_poll() {
        let Script { mut player, entered, release, log, .. } = scripted(&["finished", "start", "stop"]);
        player.start(vec![chunk(1, "first"), chunk(2, "second"), chunk(3, "third")], Options::default()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "finished");
        release.send(true).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "start");
        let (stopped, returned) = mpsc::channel();
        std::thread::spawn(move || {
            player.stop().unwrap();
            stopped.send(player).unwrap();
        });
        let player = returned.recv_timeout(Duration::from_secs(1)).expect("Stop is nonblocking");
        assert_eq!(player.status().state, State::Stopping);
        release.send(false).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "stop");
        assert_eq!(player.status().state, State::Stopping);
        release.send(false).unwrap();
        wait(&player, State::Idle);
        let events = log.lock().unwrap();
        let second = events.iter().position(|e| e == "second").unwrap();
        assert!(!events[second + 1..].iter().any(|e| e == "poll" || e == "third"));
    }

    /// Replacing an admitted synthesis does not block the caller, but the new
    /// generation cannot progress before old resources are stopped.
    #[test]
    fn replacement_during_admitted_start_waits_for_old_cleanup() {
        let Script { mut player, entered, release, log, .. } = scripted(&["start", "stop", "voices"]);
        player.start(vec![chunk(1, "old")], Options::default()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "start");
        let (accepted, returned) = mpsc::channel();
        std::thread::spawn(move || {
            player.start(vec![chunk(2, "new")], Options::default()).unwrap();
            accepted.send(player).unwrap();
        });
        let player = returned.recv_timeout(Duration::from_secs(1)).expect("replacement acceptance is nonblocking");
        assert_eq!(player.status().state, State::Preparing);
        release.send(false).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "stop");
        assert_eq!(player.status().state, State::Preparing);
        release.send(false).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "voices");
        assert_eq!(player.status().state, State::Preparing);
        {
            let events = log.lock().unwrap();
            let old = events.iter().position(|e| e == "old").unwrap();
            let discovery = events.iter().rposition(|e| e == "voices").unwrap();
            assert!(events[old + 1..discovery].iter().any(|e| e == "stop"));
            assert!(!events[old + 1..discovery].iter().any(|e| e == "poll"));
        }
        release.send(false).unwrap();
        wait(&player, State::Speaking);
        assert_eq!(player.status().page, Some(2));
    }

    /// Dropping the owner while a synthesis call is admitted invalidates pending
    /// work and cannot admit a poll or replacement after teardown is requested.
    #[test]
    fn drop_during_admitted_start_revokes_all_pending_operations() {
        let Script { mut player, entered, release, log, .. } = scripted(&["start", "stop"]);
        player.start(vec![chunk(1, "first")], Options::default()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "start");
        let (dropped, returned) = mpsc::channel();
        std::thread::spawn(move || {
            player.start(vec![chunk(2, "second")], Options::default()).unwrap();
            drop(player);
            dropped.send(()).unwrap();
        });
        returned.recv_timeout(Duration::from_secs(1)).expect("owner teardown is nonblocking");
        release.send(false).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(3)).unwrap(), "stop");
        release.send(false).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while !log.lock().unwrap().iter().any(|e| e == "dropped") {
            assert!(Instant::now() < until, "speech worker did not terminate");
            std::thread::sleep(Duration::from_millis(10));
        }
        let events = log.lock().unwrap();
        assert!(!events.iter().any(|e| e == "poll" || e == "second"));
    }

    /// Failure to revoke an admitted call cannot acknowledge Idle or allow a
    /// pending replacement (or a queued old chunk) to use the failed backend.
    #[test]
    fn failed_pending_cancellation_destroys_backend_without_acknowledging_idle_or_replacement() {
        struct Failing {
            entered: mpsc::Sender<()>,
            release: mpsc::Receiver<()>,
            active: bool,
            cleanup_entered: Option<mpsc::Sender<()>>,
            cleanup_release: mpsc::Receiver<()>,
            log: Arc<Mutex<Vec<&'static str>>>,
        }
        impl Backend for Failing {
            fn voices(&mut self) -> Result<Vec<Voice>, String> {
                Ok(Vec::new())
            }
            fn start(&mut self, _: &str, _: &Options) -> Result<(), String> {
                self.log.lock().unwrap().push("start");
                self.entered.send(()).map_err(|e| e.to_string())?;
                self.release.recv_timeout(Duration::from_secs(3)).map_err(|e| e.to_string())?;
                self.active = true;
                Ok(())
            }
            fn pause(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn resume(&mut self) -> Result<(), String> {
                self.log.lock().unwrap().push("resume");
                Ok(())
            }
            fn stop(&mut self) -> Result<(), String> {
                if self.active {
                    if let Some(entered) = self.cleanup_entered.take() {
                        entered.send(()).map_err(|e| e.to_string())?;
                        self.cleanup_release.recv_timeout(Duration::from_secs(3)).map_err(|e| e.to_string())?;
                    }
                    Err("synthetic pending cleanup failure".into())
                } else {
                    Ok(())
                }
            }
            fn finished(&mut self) -> Result<bool, String> {
                self.log.lock().unwrap().push("poll");
                Ok(false)
            }
        }
        impl Drop for Failing {
            fn drop(&mut self) {
                self.log.lock().unwrap().push("dropped");
            }
        }
        for replacement in [false, true] {
            let (entered_tx, entered) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let (cleanup_entered, cleanup) = mpsc::channel();
            let (cleanup_release, cleanup_release_rx) = mpsc::channel();
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut player = Player::with_backend(Box::new(Failing {
                entered: entered_tx,
                release: release_rx,
                active: false,
                cleanup_entered: Some(cleanup_entered),
                cleanup_release: cleanup_release_rx,
                log: log.clone(),
            }));
            player.start(vec![chunk(1, "old"), chunk(2, "queued")], Options::default()).unwrap();
            entered.recv_timeout(Duration::from_secs(3)).unwrap();
            if replacement {
                player.start(vec![chunk(3, "replacement")], Options::default()).unwrap();
                assert_eq!(player.status().state, State::Preparing);
            } else {
                player.stop().unwrap();
                assert_eq!(player.status().state, State::Stopping);
            }
            release.send(()).unwrap();
            cleanup.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(player.status().state, if replacement { State::Preparing } else { State::Stopping });
            cleanup_release.send(()).unwrap();
            wait(&player, State::Error);
            assert_eq!(player.status().error.as_deref(), Some("synthetic pending cleanup failure"));
            let until = Instant::now() + Duration::from_secs(3);
            while !log.lock().unwrap().contains(&"dropped") {
                assert!(Instant::now() < until, "failed backend must be destroyed");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(*log.lock().unwrap(), ["start", "dropped"], "failed cancellation must not permit polling, resume or another start");
            assert_eq!(player.status().state, State::Error);
        }
    }
}
