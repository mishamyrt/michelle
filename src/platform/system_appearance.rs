use std::{ffi::c_void, ptr};

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
};
use objc2_app_kit::NSApplication;
use objc2_foundation::{
    NSDictionary, NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration, NSString,
    ns_string,
};
use smol::channel::{self, Receiver, Sender};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Sender<()>]
    struct AppearanceObserver;

    impl AppearanceObserver {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn appearance_changed(
            &self,
            _: &NSString,
            _: &AnyObject,
            _: &NSDictionary,
            _: *mut c_void,
        ) {
            // Schedule the theme update after AppKit has finished applying the system change.
            let _ = self.ivars().try_send(());
        }
    }
);

pub(crate) struct SystemAppearanceObservation {
    app: Retained<NSApplication>,
    observer: Retained<AppearanceObserver>,
}

pub(crate) fn observe() -> (SystemAppearanceObservation, Receiver<()>) {
    let main_thread = MainThreadMarker::new().expect("observe the appearance on the main thread");
    let app = NSApplication::sharedApplication(main_thread);
    let (wake, changes) = channel::bounded(1);
    // Both the app and the observer are kept alive by the observation.
    let observer: Retained<AppearanceObserver> = unsafe {
        msg_send![
            super(AppearanceObserver::alloc(main_thread).set_ivars(wake)),
            init
        ]
    };
    unsafe {
        app.addObserver_forKeyPath_options_context(
            &observer,
            ns_string!("effectiveAppearance"),
            NSKeyValueObservingOptions::empty(),
            ptr::null_mut(),
        );
    }
    (SystemAppearanceObservation { app, observer }, changes)
}

impl Drop for SystemAppearanceObservation {
    fn drop(&mut self) {
        // This instance registered exactly one observation on the main thread.
        unsafe {
            self.app
                .removeObserver_forKeyPath(&self.observer, ns_string!("effectiveAppearance"));
        }
    }
}
