//! Module: hex_toolkit.tests.verify_hex.h01.support
//! Purpose: Share hardware-free helpers for the hex-h01 PCM engine scenarios.
//! Created: 2026-11-18
//! Architecture: Bounded future polling with thread-park and counting wakers, plus PCM workers
//! whose caller factory waits on a test gate and then fails through the real out-of-range
//! open refusal, which returns before any filesystem access. No helper opens a sound node.

use hex_toolkit::ChannelPosition::{FrontLeft, FrontRight};
use hex_toolkit::{
    AudioPcmAccess, AudioPcmDevice, AudioPcmDirection, AudioPcmEndpoint, AudioPcmFormat,
    AudioPcmRequest, AudioPcmWorker, ChannelPosition, MAX_AUDIO_PCM_CARD_INDEX,
    MAX_AUDIO_PCM_DEVICE_INDEX,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// Upper bound for any awaited future; every scenario completes far sooner.
pub const WAIT_LIMIT: Duration = Duration::from_secs(5);
/// Upper bound a gated factory waits before failing on its own.
const GATE_LIMIT: Duration = Duration::from_secs(10);
pub const STEREO: [ChannelPosition; 2] = [FrontLeft, FrontRight];
pub const SAMPLE_RATE: u32 = 48_000;
pub const PERIOD_FRAMES: usize = 64;
pub const BUFFER_FRAMES: usize = 256;

/// Worker label with valid indices that no helper opens: every factory below fails first.
pub fn endpoint(direction: AudioPcmDirection) -> AudioPcmEndpoint {
    AudioPcmEndpoint {
        card_index: MAX_AUDIO_PCM_CARD_INDEX,
        device_index: MAX_AUDIO_PCM_DEVICE_INDEX,
        direction,
    }
}

/// Out-of-range identity that the real open path refuses before building a node path.
pub fn unreachable_endpoint(direction: AudioPcmDirection) -> AudioPcmEndpoint {
    AudioPcmEndpoint {
        card_index: MAX_AUDIO_PCM_CARD_INDEX + 1,
        device_index: 0,
        direction,
    }
}

pub fn request(format: AudioPcmFormat, positions: &[ChannelPosition]) -> AudioPcmRequest {
    AudioPcmRequest {
        format,
        rate: SAMPLE_RATE,
        positions: positions.to_vec(),
        period_frames: PERIOD_FRAMES,
        buffer_frames: BUFFER_FRAMES,
    }
}

/// Waker that counts wakes without running anything.
#[derive(Default)]
pub struct CountingWake(AtomicUsize);

impl CountingWake {
    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl Wake for CountingWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn counting_waker() -> (Arc<CountingWake>, Waker) {
    let wake = Arc::new(CountingWake::default());
    (wake.clone(), Waker::from(wake))
}

pub fn poll_once<F: Future + Unpin>(future: &mut F, waker: &Waker) -> Poll<F::Output> {
    Pin::new(future).poll(&mut Context::from_waker(waker))
}

struct ParkWake(Thread);

impl Wake for ParkWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Poll to completion on this thread, parking between wakes; panics after WAIT_LIMIT.
pub fn wait<F: Future + Unpin>(future: &mut F) -> F::Output {
    let waker = Waker::from(Arc::new(ParkWake(thread::current())));
    let deadline = Instant::now() + WAIT_LIMIT;
    loop {
        if let Poll::Ready(output) = poll_once(future, &waker) {
            return output;
        }
        let now = Instant::now();
        assert!(
            now < deadline,
            "future did not complete within the wait limit"
        );
        thread::park_timeout(deadline - now);
    }
}

#[derive(Default)]
pub struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    pub fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    pub fn pass(&self) {
        let open = self.open.lock().unwrap();
        let _open = self
            .changed
            .wait_timeout_while(open, GATE_LIMIT, |open| !*open)
            .unwrap();
    }
}

/// How a gated factory ends once its gate opens.
#[derive(Clone, Copy)]
pub enum FactoryEnd {
    /// Return the real AudioPcmDevice::open InvalidEndpoint refusal.
    Refuse,
    Panic,
}

/// Opens its gate on drop, so no factory thread outlives a failed test for long.
pub struct GateGuard(pub Arc<Gate>);

impl GateGuard {
    pub fn release(&self) {
        self.0.open();
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.open();
    }
}

/// A worker whose factory is held at a gate, so admission runs while the state is Starting.
/// Fields drop in order: the worker owner first, then the guard releases the factory.
pub struct GatedWorker {
    pub worker: AudioPcmWorker,
    pub factory_ran: Arc<AtomicBool>,
    pub gate: GateGuard,
}

impl GatedWorker {
    pub fn release(&self) {
        self.gate.release();
    }

    /// Wait until the worker thread is inside the gated factory, so the thread is provably
    /// blocked; a closure observed before dispatch would otherwise skip the factory.
    pub fn await_factory(&self) {
        let deadline = Instant::now() + WAIT_LIMIT;
        while !self.factory_ran.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the factory never started");
            thread::yield_now();
        }
    }

    /// Close admission, release the factory and join the worker thread within WAIT_LIMIT.
    pub fn finish(self) {
        self.worker.request_shutdown();
        self.release();
        let mut completion = self.worker.completion();
        assert_eq!(wait(&mut completion), Ok(()));
    }
}

pub fn gated_worker(
    direction: AudioPcmDirection,
    format: AudioPcmFormat,
    access: AudioPcmAccess,
    positions: &[ChannelPosition],
    end: FactoryEnd,
) -> GatedWorker {
    let gate = Arc::new(Gate::default());
    let factory_ran = Arc::new(AtomicBool::new(false));
    let (factory_gate, ran) = (gate.clone(), factory_ran.clone());
    let worker = AudioPcmWorker::new_with_access(
        endpoint(direction),
        request(format, positions),
        access,
        move || {
            ran.store(true, Ordering::SeqCst);
            factory_gate.pass();
            match end {
                FactoryEnd::Refuse => AudioPcmDevice::open(unreachable_endpoint(direction)),
                FactoryEnd::Panic => panic!("hex-h01 scripted factory panic"),
            }
        },
    )
    .expect("valid worker input");
    GatedWorker {
        worker,
        factory_ran,
        gate: GateGuard(gate),
    }
}

/// Interleaved FLOAT_LE stereo worker held at its gate.
pub fn float_worker(direction: AudioPcmDirection) -> GatedWorker {
    gated_worker(
        direction,
        AudioPcmFormat::FloatLe,
        AudioPcmAccess::RwInterleaved,
        &STEREO,
        FactoryEnd::Refuse,
    )
}
