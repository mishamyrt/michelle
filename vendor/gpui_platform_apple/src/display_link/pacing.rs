//! AppKit on macOS 27 can coalesce a view's 120 Hz display link into its
//! 60 Hz update cycle when a 60 Hz external display is primary. Register the
//! same view-bound link on a separate run loop. It still follows the window
//! across screens and GPUI still pauses it when there is no work.
use super::*;
use block2::RcBlock;
use dispatch2::MainThreadBound;
use objc2::AnyThread;
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSObjectNSThreadPerformAdditions, NSPort, NSQualityOfService,
    NSThread, ns_string,
};
use std::sync::atomic::{AtomicBool, Ordering};

// Only attach() accesses this, always on the main thread. All windows share
// one sleeping run loop. The port keeps it alive between links without polling.
thread_local! {
    static CLOCK: Retained<NSThread> = {
        let run = RcBlock::new(|| -> () {
            let run_loop = NSRunLoop::currentRunLoop();
            let port = NSPort::port();
            // SAFETY: The port and run loop both belong to this thread.
            unsafe { run_loop.addPort_forMode(&port, NSRunLoopCommonModes) };
            loop {
                objc2::rc::autoreleasepool(|_| {
                    // SAFETY: Foundation's default mode is a process-lifetime constant.
                    run_loop.runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &NSDate::distantFuture());
                });
            }
        });
        // SAFETY: The block captures no state.
        let thread = unsafe { NSThread::initWithBlock(NSThread::alloc(), &run) };
        thread.setName(Some(ns_string!("GPUI display link")));
        thread.setQualityOfService(NSQualityOfService::UserInteractive);
        thread.start();
        thread
    };
}

pub(super) struct Signal {
    pending: AtomicBool,
    paused: AtomicBool,
    invalid: AtomicBool,
    target: MainThreadBound<Retained<DisplayLinkTarget>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. Only the atomic
    // flags are accessed off the main thread.
    #[unsafe(super(NSObject))]
    #[ivars = Signal]
    pub(super) struct GPUIFrameRelay;

    impl GPUIFrameRelay {
        #[unsafe(method(attachLink:))]
        fn attach_link(&self, link: &CADisplayLink) {
            if !self.ivars().invalid.load(Ordering::Acquire) {
                // SAFETY: Registration runs on the thread that owns the loop.
                unsafe { link.addToRunLoop_forMode(&NSRunLoop::currentRunLoop(), NSRunLoopCommonModes) };
            }
        }

        #[unsafe(method(displayLinkFired:))]
        fn tick(&self, _: &CADisplayLink) {
            let signal = self.ivars();
            // Coalesce missed refreshes instead of queuing catch-up frames.
            if signal.pending.swap(true, Ordering::Relaxed) {
                return;
            }
            // A native menu can hold the main dispatch queue until dismissal.
            // Foundation schedules this in common modes, including event tracking.
            // SAFETY: Foundation retains the relay until deliverFrame runs on main.
            unsafe {
                self.performSelectorOnMainThread_withObject_waitUntilDone(
                    sel!(deliverFrame), None, false,
                );
            }
        }

        #[unsafe(method(deliverFrame))]
        fn deliver_frame(&self) {
            let signal = self.ivars();
            signal.pending.store(false, Ordering::Relaxed);
            // A window can hide, close or rebuild its link before delivery.
            if !signal.invalid.load(Ordering::Acquire) && !signal.paused.load(Ordering::Acquire) {
                let target = signal.target.get(MainThreadMarker::new().unwrap());
                (target.ivars().callback)();
            }
        }
    }
);

impl GPUIFrameRelay {
    pub(super) fn invalidate(&self) {
        self.ivars().invalid.store(true, Ordering::Release);
    }

    pub(super) fn set_paused(&self, paused: bool) {
        self.ivars().paused.store(paused, Ordering::Release);
    }
}

pub(super) fn attach(
    target: &DisplayLinkTarget,
    paused: bool,
    create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>,
) -> (Retained<CADisplayLink>, Retained<GPUIFrameRelay>) {
    let signal = Signal {
        pending: AtomicBool::new(false),
        paused: AtomicBool::new(paused),
        invalid: AtomicBool::new(false),
        target: MainThreadBound::new(target.retain(), target.mtm()),
    };
    // SAFETY: Initialize NSObject after installing the relay state.
    let relay: Retained<GPUIFrameRelay> =
        unsafe { msg_send![super(GPUIFrameRelay::alloc().set_ivars(signal)), init] };
    let link = create(&relay, sel!(displayLinkFired:));
    link.setPaused(paused);
    // SAFETY: attachLink: accepts a CADisplayLink. Foundation retains both
    // the receiver and argument until asynchronous delivery.
    CLOCK.with(|thread| unsafe {
        relay.performSelector_onThread_withObject_waitUntilDone(
            sel!(attachLink:),
            thread,
            Some(&link),
            false,
        );
    });
    (link, relay)
}
