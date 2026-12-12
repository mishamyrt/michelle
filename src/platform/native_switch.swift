import SwiftUI

private extension NSView {
    var nativeSwitch: NSSwitch? {
        if let control = self as? NSSwitch { return control }
        return subviews.lazy.compactMap { $0.nativeSwitch }.first
    }
}

private struct ThemedSwitch: View {
    weak var host: NSView?
    let activate: @convention(c) (NSView, Bool) -> Void
    var on = false
    var enabled = true
    var label = ""
    var accent = Color.accentColor

    var body: some View {
        Toggle(label, isOn: Binding(get: { on }, set: { proposed in
            guard let host, enabled, !host.isHiddenOrHasHiddenAncestor else { return }
            activate(host, proposed)
        }))
        .toggleStyle(.switch)
        .labelsHidden()
        .tint(accent)
        .disabled(!enabled)
        .focusable(false)
        .fixedSize()
    }
}

@MainActor
@_cdecl("michelle_switch_new")
func makeSwitch(
    _ host: NSView,
    _ activate: @escaping @convention(c) (NSView, Bool) -> Void
) -> UnsafeMutableRawPointer {
    let view = NSHostingView(rootView: ThemedSwitch(host: host, activate: activate))
    host.addSubview(view)
    view.setFrameSize(view.fittingSize)
    view.layoutSubtreeIfNeeded()
    // Keep the compact AppKit metrics and leave keyboard focus to GPUI.
    if let control = view.nativeSwitch {
        control.refusesFirstResponder = true
        view.setFrameSize(control.frame.size)
    }
    view.sizingOptions = []
    return Unmanaged.passRetained(view).toOpaque()
}

@MainActor
@_cdecl("michelle_switch_update")
func updateSwitch(
    _ view: NSView, _ on: Bool, _ enabled: Bool, _ label: NSString?,
    _ red: Float, _ green: Float, _ blue: Float, _ alpha: Float
) {
    let view = view as! NSHostingView<ThemedSwitch>
    var content = view.rootView
    content.on = on
    content.enabled = enabled
    content.label = label as String? ?? ""
    content.accent = Color(
        .sRGB, red: Double(red), green: Double(green), blue: Double(blue), opacity: Double(alpha)
    )
    view.rootView = content
    view.nativeSwitch?.setAccessibilityLabel(label as String?)
}
