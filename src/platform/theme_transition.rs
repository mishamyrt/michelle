use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};

use gpui::{App, Window};
use gpui_apple::theme_transition::{SnapshotLoader, SnapshotRenderer};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, ProtocolObject},
};
use objc2_app_kit::NSView;
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{
    CAMetalDisplayLink, CAMetalDisplayLinkDelegate, CAMetalDisplayLinkUpdate, CAMetalLayer,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::theme_snapshot::SnapshotWindow;

const DURATION: Duration = Duration::from_millis(650);
// ScreenCaptureKit can take several hundred milliseconds during a system theme change.
const CAPTURE_TIMEOUT: Duration = Duration::from_millis(500);
const PRESENTATION_TIMEOUT: Duration = Duration::from_millis(150);

thread_local! {
    static TRANSITION: RefCell<Weak<ThemeTransition>> = const { RefCell::new(Weak::new()) };
}

#[derive(Default)]
struct ThemeTransition {
    animation: RefCell<Option<SnapshotAnimation>>,
}

impl ThemeTransition {
    fn is_current(&self) -> bool {
        TRANSITION.with_borrow(|current| std::ptr::eq(current.as_ptr(), self))
    }
}

pub(crate) fn apply(
    window: &mut Window,
    cx: &mut App,
    target_dark: Option<bool>,
    apply_theme: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if let Some(previous) = TRANSITION.with_borrow_mut(std::mem::take).upgrade() {
        previous.animation.borrow_mut().take();
    }
    let Some((view, main_thread)) = native_view(window) else {
        apply_theme(window, cx);
        return;
    };
    let Some(layer) = metal_layer(view) else {
        apply_theme(window, cx);
        return;
    };
    let Some(target_dark) = target_dark.filter(|_| !cx.reduce_motion() && window.is_visible())
    else {
        apply_theme(window, cx);
        return;
    };

    let Some(number) = view
        .window()
        .and_then(|window| u32::try_from(window.windowNumber()).ok())
    else {
        apply_theme(window, cx);
        return;
    };
    let transition = Rc::new(ThemeTransition::default());
    TRANSITION.with_borrow_mut(|current| *current = Rc::downgrade(&transition));
    // Let GPUI present the dismissed theme picker before capturing the old colors.
    window.refresh();
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |window, cx| {
            if !transition.is_current() {
                return;
            }
            if cx.reduce_motion() || !window.is_visible() {
                apply_theme(window, cx);
                return;
            }
            let result = super::theme_snapshot::capture(
                number,
                layer.bounds(),
                layer.drawableSize(),
                SnapshotLoader::new(&layer, main_thread),
            );
            window
                .spawn(cx, async move |cx| {
                    let snapshot = futures_lite::future::race(
                        async { result.recv().await.ok().flatten() },
                        async {
                            cx.background_executor().timer(CAPTURE_TIMEOUT).await;
                            None
                        },
                    )
                    .await;
                    let _ = cx.update(|window, cx| {
                        if !transition.is_current() {
                            return;
                        }
                        if cx.reduce_motion() || !window.is_visible() {
                            apply_theme(window, cx);
                        } else if let Some(snapshot) = snapshot
                            && let Some((view, _)) = native_view(window)
                            && let Some(overlay) = SnapshotWindow::above(view, main_thread)
                            && let Some(renderer) = SnapshotRenderer::new(
                                &layer,
                                &overlay.layer,
                                snapshot,
                                !target_dark,
                                main_thread,
                            )
                        {
                            let (animation, presented) =
                                SnapshotAnimation::new(renderer, overlay, main_thread);
                            transition.animation.replace(Some(animation));
                            play(transition, presented, window, cx, apply_theme);
                        } else {
                            apply_theme(window, cx);
                        }
                    });
                })
                .detach();
        });
    });
}

fn play(
    transition: Rc<ThemeTransition>,
    presented: smol::channel::Receiver<()>,
    window: &Window,
    cx: &mut App,
    apply_theme: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    window
        .spawn(cx, async move |cx| {
            let ready =
                futures_lite::future::race(async { presented.recv().await.is_ok() }, async {
                    cx.background_executor().timer(PRESENTATION_TIMEOUT).await;
                    false
                })
                .await;
            let started = cx
                .update(|window, cx| {
                    if !transition.is_current() {
                        return false;
                    }
                    let started = ready
                        && !cx.reduce_motion()
                        && is_ordered_in(window)
                        && transition
                            .animation
                            .borrow()
                            .as_ref()
                            .is_some_and(|animation| {
                                animation.matches_layer_size()
                                    && animation.delegate.ivars().progress.borrow_mut().start()
                            });
                    if started {
                        finish_animation(transition.clone(), window);
                    } else {
                        transition.animation.borrow_mut().take();
                    }
                    apply_theme(window, cx);
                    started
                })
                .unwrap_or(false);
            if started {
                // The overlay can occlude the parent and stop its frame callbacks.
                cx.background_executor().timer(DURATION).await;
            }
            transition.animation.borrow_mut().take();
        })
        .detach();
}

fn finish_animation(transition: Rc<ThemeTransition>, window: &Window) {
    window.on_next_frame(move |window, cx| {
        let running = transition
            .animation
            .borrow()
            .as_ref()
            .is_some_and(|animation| {
                animation.matches_layer_size()
                    && animation.delegate.ivars().progress.borrow().running()
            });
        if running && !cx.reduce_motion() && is_ordered_in(window) {
            finish_animation(transition, window);
        } else {
            transition.animation.borrow_mut().take();
        }
    });
}

struct SnapshotAnimation {
    display_link: Retained<CAMetalDisplayLink>,
    delegate: Retained<SnapshotDisplayDelegate>,
    _overlay: SnapshotWindow,
}

impl SnapshotAnimation {
    fn new(
        renderer: SnapshotRenderer,
        overlay: SnapshotWindow,
        main_thread: MainThreadMarker,
    ) -> (Self, smol::channel::Receiver<()>) {
        let (ready, presented) = smol::channel::bounded(1);
        let display_link =
            CAMetalDisplayLink::initWithMetalLayer(CAMetalDisplayLink::alloc(), renderer.layer());
        let delegate: Retained<SnapshotDisplayDelegate> = unsafe {
            msg_send![
                super(
                    SnapshotDisplayDelegate::alloc(main_thread).set_ivars(SnapshotFrames {
                        renderer,
                        progress: RefCell::default(),
                        ready,
                    })
                ),
                init
            ]
        };
        display_link.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The delegate and the AppKit overlay both live on the main thread.
        unsafe {
            display_link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes)
        };
        (
            Self {
                display_link,
                delegate,
                _overlay: overlay,
            },
            presented,
        )
    }

    fn matches_layer_size(&self) -> bool {
        self.delegate.ivars().renderer.matches_layer_size()
    }
}

impl Drop for SnapshotAnimation {
    fn drop(&mut self) {
        self.display_link.invalidate();
    }
}

struct SnapshotFrames {
    renderer: SnapshotRenderer,
    progress: RefCell<SnapshotProgress>,
    ready: smol::channel::Sender<()>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SnapshotFrames]
    struct SnapshotDisplayDelegate;

    unsafe impl CAMetalDisplayLinkDelegate for SnapshotDisplayDelegate {
        #[allow(
            non_snake_case,
            reason = "matches the generated Core Animation delegate"
        )]
        #[unsafe(method(metalDisplayLink:needsUpdate:))]
        fn metalDisplayLink_needsUpdate(
            &self,
            _: &CAMetalDisplayLink,
            update: &CAMetalDisplayLinkUpdate,
        ) {
            let frames = self.ivars();
            if frames.renderer.matches_layer_size() {
                let mut progress = frames.progress.borrow_mut();
                progress.frame(|progress, presented| {
                    frames
                        .renderer
                        .present(&update.drawable(), progress, presented);
                });
                if matches!(*progress, SnapshotProgress::Presented) {
                    let _ = frames.ready.try_send(());
                }
            }
        }
    }
);

#[derive(Default)]
enum SnapshotProgress {
    #[default]
    NeedsFirstFrame,
    AwaitingPresentation(Receiver<bool>),
    Presented,
    Running(Instant),
}

impl SnapshotProgress {
    fn read_presentation(&mut self) {
        if let Self::AwaitingPresentation(receiver) = self {
            match receiver.try_recv() {
                Ok(true) => *self = Self::Presented,
                Err(TryRecvError::Empty) => (),
                // The compositor can drop the first frame while the overlay appears.
                Ok(false) | Err(TryRecvError::Disconnected) => *self = Self::NeedsFirstFrame,
            }
        }
    }

    fn frame(&mut self, render: impl FnOnce(f32, Option<Sender<bool>>)) {
        self.read_presentation();
        match self {
            Self::NeedsFirstFrame => {
                let (presented, result) = mpsc::channel();
                *self = Self::AwaitingPresentation(result);
                render(0.0, Some(presented));
            }
            Self::Running(started) => {
                render(started.elapsed().div_duration_f32(DURATION).min(1.0), None)
            }
            Self::AwaitingPresentation(_) | Self::Presented => (),
        }
    }

    fn start(&mut self) -> bool {
        self.read_presentation();
        if matches!(self, Self::Presented) {
            *self = Self::Running(Instant::now());
            true
        } else {
            false
        }
    }

    fn running(&self) -> bool {
        matches!(self, Self::Running(started) if started.elapsed() < DURATION)
    }
}

fn native_view(window: &Window) -> Option<(&NSView, MainThreadMarker)> {
    let main_thread = MainThreadMarker::new()?;
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // GPUI owns the NSView for the lifetime of the window handle.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    Some((view, main_thread))
}

fn is_ordered_in(window: &Window) -> bool {
    native_view(window)
        .and_then(|(view, _)| view.window())
        .is_some_and(|window| window.isVisible() && !window.isMiniaturized())
}

fn metal_layer(view: &NSView) -> Option<Retained<CAMetalLayer>> {
    view.layer()?.downcast().ok()
}

#[cfg(test)]
mod tests {
    use super::SnapshotProgress;

    #[test]
    fn theme_waits_for_a_presented_retry_after_the_first_frame_is_dropped() {
        let mut progress = SnapshotProgress::default();
        assert!(!progress.start());
        progress.frame(|fraction, presented| {
            assert_eq!(fraction, 0.0);
            presented.unwrap().send(false).unwrap();
        });
        assert!(!progress.start());

        let mut retry = None;
        progress.frame(|fraction, presented| {
            assert_eq!(fraction, 0.0);
            retry = presented;
        });
        assert!(!progress.start());
        progress.frame(|_, _| panic!("the retry is still in flight"));

        retry.unwrap().send(true).unwrap();
        assert!(progress.start());
        assert!(!progress.start());
    }
}
