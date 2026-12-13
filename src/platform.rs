use gpui::Window;

mod alert;
pub(crate) mod glass_button;
mod native_control;
pub(crate) mod native_segments;
pub(crate) mod native_switch;
pub(crate) mod system_appearance;
mod theme_snapshot;
mod theme_snapshot_renderer;
pub(crate) mod theme_transition;

fn native_view(window: &Window) -> Option<(&objc2_app_kit::NSView, objc2::MainThreadMarker)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let main_thread = MainThreadMarker::new()?;
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // GPUI owns the NSView for the lifetime of the window handle.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    Some((view, main_thread))
}

/// GPUI exposes the cancel role, but only AppKit exposes destructive buttons.
pub(crate) fn prompt_destructive(
    window: &mut Window,
    cx: &mut gpui::App,
    title: &str,
    detail: &str,
    cancel: &str,
    action: &str,
) -> impl Future<Output = bool> + use<> {
    use block2::RcBlock;
    use gpui::{PromptButton, PromptLevel};
    use std::cell::Cell;

    let answer = if let Some((view, mtm)) = native_view(window)
        && let Some(parent) = view.window()
    {
        let alert = alert::destructive_alert(mtm, title, detail, cancel, action);
        let (sender, receiver) = futures::channel::oneshot::channel();
        let sender = Cell::new(Some(sender));
        let completion = RcBlock::new(move |response: isize| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(response as usize);
            }
        });
        // Present after GPUI finishes dispatching the menu action.
        cx.foreground_executor()
            .spawn(async move {
                if parent.isVisible() {
                    alert.beginSheetModalForWindow_completionHandler(&parent, Some(&completion));
                }
            })
            .detach();
        receiver
    } else {
        window.prompt(
            PromptLevel::Warning,
            title,
            Some(detail),
            &[PromptButton::cancel(cancel), PromptButton::new(action)],
            cx,
        )
    };
    async move { matches!(answer.await, Ok(1)) }
}

fn appkit_frame(
    bounds: gpui::Bounds<gpui::Pixels>,
    parent_height: f64,
    flipped: bool,
) -> objc2_foundation::NSRect {
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let width = f64::from(bounds.size.width);
    let height = f64::from(bounds.size.height);
    let x = f64::from(bounds.origin.x);
    let top = f64::from(bounds.origin.y);
    let y = if flipped {
        top
    } else {
        parent_height - top - height
    };
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ToolbarControl {
    Sidebar,
    ShowSidebar,
    NewChat,
    OpenPanel,
    ClosePanel,
    AddSurface,
    Environment,
    Editor,
    SettingsHistory,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClockFormat {
    TwelveHour,
    #[default]
    TwentyFourHour,
}

impl gpui::Global for ClockFormat {}

impl ClockFormat {
    pub fn current(cx: &gpui::App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn pattern(self) -> &'static str {
        match self {
            Self::TwelveHour => "%-I:%M %p",
            Self::TwentyFourHour => "%H:%M",
        }
    }
}

pub fn system_clock_format() -> ClockFormat {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSDateFormatter, NSDateFormatterStyle, NSLocale};

    autoreleasepool(|_| {
        let formatter = NSDateFormatter::new();
        formatter.setLocale(Some(&NSLocale::autoupdatingCurrentLocale()));
        formatter.setTimeStyle(NSDateFormatterStyle::ShortStyle);
        let pattern = formatter.dateFormat().to_string();
        if pattern.contains(['H', 'k']) {
            ClockFormat::TwentyFourHour
        } else {
            ClockFormat::TwelveHour
        }
    })
}

mod sidecar;
pub use sidecar::configure_touch_scrolling;

/// GPUI exposes scroll deltas after macOS applies Natural Scrolling.
/// Keep the sidebar moving with the fingers in either configuration.
pub(crate) fn horizontal_swipe_is_right(dx: gpui::Pixels) -> Option<bool> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEventPhase, NSEventType};

    let event = NSApplication::sharedApplication(MainThreadMarker::new()?).currentEvent()?;
    if event.r#type() != NSEventType::ScrollWheel
        || !event
            .phase()
            .intersects(NSEventPhase::Began | NSEventPhase::Changed)
    {
        return None;
    }
    Some((dx > gpui::Pixels::ZERO) == event.isDirectionInvertedFromDevice())
}

pub fn show_about_panel() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    NSApplication::sharedApplication(main_thread).orderFrontStandardAboutPanel(None);
}

/// Register embedded font data with CoreText at process scope. GPUI's
/// `add_fonts` only feeds its private font-kit source, which CoreText cascade
/// matching cannot see — and it refuses symbols-only faces outright (fonts
/// with no 'm' glyph). Fonts referenced through `FontFallbacks` therefore
/// must be registered here instead.
pub fn register_fonts_with_coretext(fonts: &[&'static [u8]]) -> anyhow::Result<()> {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const u8,
            size: usize,
            release_callback: *const c_void,
        ) -> *mut c_void;
        fn CGFontCreateWithDataProvider(provider: *mut c_void) -> *mut c_void;
        fn CGDataProviderRelease(provider: *mut c_void);
        fn CGFontRelease(font: *mut c_void);
    }
    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterGraphicsFont(font: *mut c_void, error: *mut *mut c_void) -> bool;
    }

    for (index, data) in fonts.iter().enumerate() {
        unsafe {
            let provider = CGDataProviderCreateWithData(
                std::ptr::null_mut(),
                data.as_ptr(),
                data.len(),
                std::ptr::null(),
            );
            anyhow::ensure!(!provider.is_null(), "font {index}: not a readable buffer");
            let font = CGFontCreateWithDataProvider(provider);
            CGDataProviderRelease(provider);
            anyhow::ensure!(!font.is_null(), "font {index}: not a valid font");
            let registered = CTFontManagerRegisterGraphicsFont(font, std::ptr::null_mut());
            CGFontRelease(font);
            anyhow::ensure!(registered, "font {index}: CoreText registration failed");
        }
    }
    Ok(())
}

pub fn init_reduce_motion(cx: &mut gpui::App) {
    use objc2_app_kit::NSWorkspace;

    cx.set_reduce_motion(NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion());
}

/// Deliver an audible macOS notification. GPUI owns the notification-center
/// delegate (and therefore click responses); Michelle only supplies content here
/// because GPUI's generic payload does not currently expose a sound field.
pub fn show_task_notification(tag: &str, title: &str, body: &str) {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
        UNNotificationSound, UNUserNotificationCenter,
    };

    // UserNotifications raises an Objective-C exception for an executable
    // outside an application bundle, including unit tests and `cargo run`.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return;
    }

    let tag = tag.to_owned();
    let title = title.to_owned();
    let body = body.to_owned();
    let authorization = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        if !granted.as_bool() {
            return;
        }

        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setBody(&NSString::from_str(&body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));

        // A nil trigger delivers immediately. The stable task tag replaces an
        // older completion banner for the same task and comes back on click.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&tag),
            &content,
            None,
        );
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, None);
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &authorization,
        );
}

fn app_icon_for_application_path(
    application_path: &objc2_foundation::NSString,
) -> Option<std::sync::Arc<gpui::Image>> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};

    let image = NSWorkspace::sharedWorkspace().iconForFile(application_path);
    image.setSize(NSSize::new(32.0, 32.0));
    // Extract one small representation. `TIFFRepresentation` would serialize
    // the icon's entire rep stack — ~72 MB and hundreds of milliseconds per
    // app for a 1024px icon — and then hand GPUI a 1024px PNG to decode on
    // first paint. Proposing a 32pt rect selects the nearest small rep.
    let mut proposed = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(32.0, 32.0));
    let cg_image =
        unsafe { image.CGImageForProposedRect_context_hints(&mut proposed, None, None) }?;
    let bitmap_rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg_image);
    let properties = NSDictionary::new();
    let png_data = unsafe {
        bitmap_rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    let bytes = unsafe { png_data.as_bytes_unchecked() };
    (!bytes.is_empty()).then(|| {
        std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            bytes.to_vec(),
        ))
    })
}

pub fn load_app_icon_for_bundle_id(bundle_id: &str) -> Option<std::sync::Arc<gpui::Image>> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;

    let bundle_id = NSString::from_str(bundle_id);
    let application_url =
        NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&bundle_id)?;
    let application_path = application_url.path()?;
    app_icon_for_application_path(&application_path)
}

/// A folder-capable application the header's "open project in" control can
/// target, resolved against what is installed on this machine.
#[derive(Clone)]
pub struct ExternalApp {
    /// Stable identifier persisted as the user's preferred target.
    pub id: &'static str,
    pub label: &'static str,
    /// The bundle id that resolved here, for launching.
    pub bundle_id: &'static str,
    pub icon: std::sync::Arc<gpui::Image>,
}

/// Known folder-capable apps in menu order — editors, the file manager,
/// terminals, IDEs. An entry lists every bundle id it ships under; the first
/// installed one wins.
const TERMY_BUNDLE_ID: &str = "com.lassevestergaard.termy";

const OPEN_IN_CATALOG: &[(&str, &str, &[&str])] = &[
    ("vscode", "VS Code", &["com.microsoft.VSCode"]),
    ("cursor", "Cursor", &["com.todesktop.230313mzl4w4u92"]),
    ("zed", "Zed", &["dev.zed.Zed", "dev.zed.Zed-Preview"]),
    ("finder", "Finder", &["com.apple.finder"]),
    ("terminal", "Terminal", &["com.apple.Terminal"]),
    ("termy", "Termy", &[TERMY_BUNDLE_ID]),
    ("iterm2", "iTerm2", &["com.googlecode.iterm2"]),
    ("kitty", "Kitty", &["net.kovidgoyal.kitty"]),
    ("ghostty", "Ghostty", &["com.mitchellh.ghostty"]),
    ("warp", "Warp", &["dev.warp.Warp-Stable", "dev.warp.Warp"]),
    ("xcode", "Xcode", &["com.apple.dt.Xcode"]),
    (
        "android-studio",
        "Android Studio",
        &["com.google.android.studio"],
    ),
];

/// Resolve which catalog apps are installed, with their icons.
pub fn detect_open_in_apps() -> Vec<ExternalApp> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;

    let workspace = NSWorkspace::sharedWorkspace();
    OPEN_IN_CATALOG
        .iter()
        .filter_map(|&(id, label, bundle_ids)| {
            bundle_ids.iter().find_map(|&bundle_id| {
                let application_url = workspace
                    .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?;
                let application_path = application_url.path()?;
                Some(ExternalApp {
                    id,
                    label,
                    bundle_id,
                    icon: app_icon_for_application_path(&application_path)?,
                })
            })
        })
        .collect()
}

/// Open `path` in the application `bundle_id`, activating it. Launch Services
/// delivers the open asynchronously, so this never blocks.
pub fn open_path_in_app(path: &std::path::Path, bundle_id: &str) {
    use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
    use objc2_foundation::{NSArray, NSString, NSURL};

    let workspace = NSWorkspace::sharedWorkspace();
    let Some(application_url) =
        workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))
    else {
        return;
    };
    let url = if bundle_id == TERMY_BUNDLE_ID {
        // Termy rejects folder file URLs; its public new-tab route accepts the
        // working directory as an encoded query parameter instead.
        let Some(url) = NSURL::URLWithString(&NSString::from_str(&termy_open_url(path))) else {
            return;
        };
        url
    } else {
        NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
    };
    workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_retained_slice(&[url]),
        &application_url,
        &NSWorkspaceOpenConfiguration::configuration(),
        None,
    );
}

fn termy_open_url(path: &std::path::Path) -> String {
    let mut url = url::Url::parse("termy://new").expect("static Termy URL should be valid");
    url.query_pairs_mut()
        .append_pair("dir", &path.to_string_lossy());
    url.into()
}

/// Reveal `path` in Finder.
pub fn reveal_in_file_manager(path: &std::path::Path, cx: &gpui::App) {
    cx.reveal_path(path);
}

/// Open `path` with its default application — a document in its editor.
pub fn open_with_default_app(path: &std::path::Path, cx: &gpui::App) {
    cx.open_with_system(path);
}

/// Keep Michelle's single main window alive when the user closes it. This preserves
/// the current session and lets a Dock activation reveal the same GPUI window.
pub fn configure_main_window_close_behavior(window: &Window, cx: &gpui::App) {
    window.on_window_should_close(cx, |window, _| {
        hide_window(window);
        false
    });
}

pub fn hide_window(window: &mut Window) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let Some(_main_thread) = MainThreadMarker::new() else {
        return;
    };

    // GPUI owns this view and its NSWindow. AppKit access stays on the main
    // thread, and orderOut hides without triggering GPUI's close callback.
    unsafe {
        let view = handle.ns_view.cast::<NSView>().as_ref();
        if let Some(native_window) = view.window() {
            native_window.orderOut(None);
        }
    }
}

const SIDEBAR_WIDTH: f64 = 252.0;

fn sidebar_tint_view(
    content: &objc2_app_kit::NSView,
) -> Option<objc2::rc::Retained<objc2_app_kit::NSView>> {
    use objc2_app_kit::NSUserInterfaceItemIdentification;
    use objc2_foundation::ns_string;

    content
        .subviews()
        .iter()
        .find(|view| view.identifier().as_deref() == Some(ns_string!("MichelleSidebarTint")))
}

pub fn limit_window_width(window: &Window, width: f64) {
    use objc2_app_kit::{NSView, NSWindowCollectionBehavior};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // GPUI supplies the live NSView on the main thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    if let Some(window) = view.window() {
        let mut maximum = window.contentMaxSize();
        maximum.width = width;
        window.setContentMaxSize(maximum);
        window.setCollectionBehavior(
            window.collectionBehavior() | NSWindowCollectionBehavior::FullScreenNone,
        );
    }
}

pub fn start_window_move(window: &Window) {
    window.start_window_move();
}

/// Match Cursor's macOS glass window stack without asking GPUI's transparent
/// Metal target to blend two translucent quads. The semantic tint is a native
/// view above active Sidebar vibrancy; GPUI paints clear sidebar chrome and one
/// translucent interaction layer above it.
pub fn configure_sidebar_material(window: &Window, dark: bool, sidebar: gpui::Hsla) {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSColor, NSUserInterfaceItemIdentification, NSView,
        NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
        NSVisualEffectView, NSWindowOrderingMode,
    };
    use objc2_foundation::ns_string;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };

    // GPUI owns the view hierarchy and creates the effect view before the
    // root entity is installed. We only adjust public AppKit properties.
    unsafe {
        let view = handle.ns_view.cast::<NSView>().as_ref();
        let Some(native_window) = view.window() else {
            return;
        };
        let background = if dark {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.25)
        } else {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.0)
        };

        let Some(content_view) = native_window.contentView() else {
            return;
        };

        let mut configured_effect = false;
        for subview in content_view.subviews().iter() {
            let Some(effect_view) = subview.downcast_ref::<NSVisualEffectView>() else {
                continue;
            };
            effect_view.setMaterial(NSVisualEffectMaterial::Sidebar);
            effect_view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            effect_view.setState(NSVisualEffectState::Active);
            configured_effect = true;
        }
        if !configured_effect {
            return;
        }
        native_window.setBackgroundColor(Some(&background));

        let color = gpui::Rgba::from(sidebar);
        let tint = NSColor::colorWithSRGBRed_green_blue_alpha(
            color.r.into(),
            color.g.into(),
            color.b.into(),
            color.a.into(),
        );

        let tint_view = sidebar_tint_view(&content_view).unwrap_or_else(|| {
            let mut frame = content_view.bounds();
            frame.size.width = SIDEBAR_WIDTH;
            let tint_view = NSView::initWithFrame(NSView::alloc(main_thread), frame);
            tint_view.setIdentifier(Some(ns_string!("MichelleSidebarTint")));
            tint_view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
            tint_view.setWantsLayer(true);
            content_view.addSubview_positioned_relativeTo(
                &tint_view,
                NSWindowOrderingMode::Below,
                Some(view),
            );
            tint_view
        });
        if let Some(layer) = tint_view.layer() {
            layer.setBackgroundColor(Some(&tint.CGColor()));
        }
    }
}

pub fn set_sidebar_material_width(window: &Window, width: f32) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let Some(_main_thread) = MainThreadMarker::new() else {
        return;
    };

    unsafe {
        let view = handle.ns_view.cast::<NSView>().as_ref();
        let Some(native_window) = view.window() else {
            return;
        };
        if let Some(tint_view) = native_window
            .contentView()
            .as_deref()
            .and_then(sidebar_tint_view)
        {
            let mut frame = tint_view.frame();
            frame.size.width = width.into();
            tint_view.setFrame(frame);
        }
    }
}

/// Apply the selected appearance, sampling the app's current system appearance
/// when `dark` is `None`. Pin it so AppKit waits for the theme transition.
pub fn set_window_appearance(window: &Window, dark: Option<bool>) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSApplication, NSView,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };

    unsafe {
        let view = handle.ns_view.cast::<NSView>().as_ref();
        let Some(native_window) = view.window() else {
            return;
        };
        let appearance = match dark {
            Some(dark) => NSAppearance::appearanceNamed(if dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }),
            None => Some(NSApplication::sharedApplication(main_thread).effectiveAppearance()),
        };
        native_window.setAppearance(appearance.as_deref());
    }
}

#[cfg(test)]
mod macos_tests {
    use std::{borrow::Cow, path::Path};

    use super::termy_open_url;

    #[test]
    fn termy_projects_use_the_new_tab_deeplink() {
        let url = url::Url::parse(&termy_open_url(Path::new("/tmp/project +%")))
            .expect("Termy deeplink should be valid");

        assert_eq!(url.scheme(), "termy");
        assert_eq!(url.host_str(), Some("new"));
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            vec![(Cow::Borrowed("dir"), Cow::Borrowed("/tmp/project +%"))]
        );
    }
}
