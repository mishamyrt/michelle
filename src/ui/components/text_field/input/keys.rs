use gpui::{App, KeyBinding, actions};

actions!(
    composer,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        LineStart,
        LineEnd,
        ParagraphStart,
        ParagraphEnd,
        ParagraphBackward,
        ParagraphForward,
        MoveToPreviousWord,
        MoveToNextWord,
        SelectToStart,
        SelectToEnd,
        SelectToLineStart,
        SelectToLineEnd,
        SelectToParagraphStart,
        SelectToParagraphEnd,
        SelectParagraphBackward,
        SelectParagraphForward,
        SelectToPreviousWord,
        SelectToNextWord,
        DeleteToLineStart,
        DeleteToLineEnd,
        DeleteToParagraphStart,
        DeleteToParagraphEnd,
        DeleteToPreviousWord,
        DeleteToNextWord,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        Enter,
        Newline,
        SubmitSteer,
        Clear,
    ]
);

/// The full table, with the AppKit selector each chord answers to, is in
/// `docs/text-field-keys.md`.
pub fn init_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        // Bindings match modifiers exactly, so an unbound shift chord would
        // swallow the keystroke; native fields treat it as a plain delete.
        KeyBinding::new("shift-backspace", Backspace, Some("TextInput")),
        KeyBinding::new("shift-delete", Delete, Some("TextInput")),
        KeyBinding::new("alt-backspace", DeleteToPreviousWord, Some("TextInput")),
        KeyBinding::new("alt-delete", DeleteToNextWord, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("up", Up, Some("TextInput")),
        KeyBinding::new("down", Down, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        // Home and End are platform-split below: macOS points them at the
        // document, Windows and the Linux desktops at the line.
        //
        // Shift extends by one rendered row, and past the first or last row it
        // reaches the field's own start or end the way a native field does.
        KeyBinding::new("shift-up", SelectUp, Some("TextInput")),
        KeyBinding::new("shift-down", SelectDown, Some("TextInput")),
        KeyBinding::new("alt-left", MoveToPreviousWord, Some("TextInput")),
        KeyBinding::new("alt-right", MoveToNextWord, Some("TextInput")),
        KeyBinding::new("alt-shift-left", SelectToPreviousWord, Some("TextInput")),
        KeyBinding::new("alt-shift-right", SelectToNextWord, Some("TextInput")),
        KeyBinding::new("secondary-a", SelectAll, Some("TextInput")),
        KeyBinding::new("secondary-v", Paste, Some("TextInput")),
        KeyBinding::new("secondary-c", Copy, Some("TextInput")),
        KeyBinding::new("secondary-x", Cut, Some("TextInput")),
        KeyBinding::new("secondary-z", Undo, Some("TextInput")),
        KeyBinding::new("secondary-shift-z", Redo, Some("TextInput")),
        KeyBinding::new("enter", Enter, Some("TextInput")),
        KeyBinding::new("shift-enter", Newline, Some("TextInput")),
        // Native field editors take ctrl-enter and alt-enter as a literal line
        // break where Enter itself would submit.
        KeyBinding::new("ctrl-enter", Newline, Some("TextInput")),
        KeyBinding::new("alt-enter", Newline, Some("TextInput")),
        // While a turn is running, Enter queues a follow-up; the platform's
        // primary modifier + Enter injects it when the provider supports it.
        KeyBinding::new("secondary-enter", SubmitSteer, Some("TextInput")),
        // Two-stage escape for fields that opt in via `clear_on_escape`:
        // the handler propagates when the field is empty (or not opted in),
        // and the keystroke falls through to the surface's own escape —
        // dismiss a popover, close the palette, cancel the turn.
        KeyBinding::new("escape", Clear, Some("TextInput")),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        // Home and End reach the document ends on macOS; the line ends live on
        // the cmd and emacs chords below.
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
        KeyBinding::new("shift-home", SelectToStart, Some("TextInput")),
        KeyBinding::new("shift-end", SelectToEnd, Some("TextInput")),
        // cmd-backspace clears the line, not the whole field: a stray chord in
        // a long draft should cost one line, not the draft.
        KeyBinding::new("cmd-backspace", DeleteToLineStart, Some("TextInput")),
        KeyBinding::new("cmd-delete", DeleteToLineEnd, Some("TextInput")),
        KeyBinding::new("ctrl-h", Backspace, Some("TextInput")),
        KeyBinding::new("ctrl-d", Delete, Some("TextInput")),
        // Native macOS maps ctrl-backspace to a (decomposing) backspace and
        // ctrl-forward-delete to a plain forward delete; with shift held as
        // well the chord still deletes.
        KeyBinding::new("ctrl-backspace", Backspace, Some("TextInput")),
        KeyBinding::new("ctrl-delete", Delete, Some("TextInput")),
        KeyBinding::new("ctrl-shift-backspace", Backspace, Some("TextInput")),
        KeyBinding::new("ctrl-shift-delete", Delete, Some("TextInput")),
        // The emacs kills work on the logical line — `deleteToEndOfParagraph:`
        // in AppKit, the whole input line in readline — so a soft wrap does
        // not stop them; only cmd-backspace/cmd-delete are row-scoped.
        KeyBinding::new("ctrl-u", DeleteToParagraphStart, Some("TextInput")),
        KeyBinding::new("ctrl-k", DeleteToParagraphEnd, Some("TextInput")),
        // Emacs word motion and the ctrl-alt spelling of the word backspace.
        KeyBinding::new(
            "ctrl-alt-backspace",
            DeleteToPreviousWord,
            Some("TextInput"),
        ),
        KeyBinding::new("ctrl-alt-b", MoveToPreviousWord, Some("TextInput")),
        KeyBinding::new("ctrl-alt-f", MoveToNextWord, Some("TextInput")),
        KeyBinding::new("ctrl-alt-shift-b", SelectToPreviousWord, Some("TextInput")),
        KeyBinding::new("ctrl-alt-shift-f", SelectToNextWord, Some("TextInput")),
        KeyBinding::new("ctrl-b", Left, Some("TextInput")),
        KeyBinding::new("ctrl-f", Right, Some("TextInput")),
        // The vertical half of the emacs motion set, bound system-wide on
        // macOS and previously the only part of it missing here.
        KeyBinding::new("ctrl-p", Up, Some("TextInput")),
        KeyBinding::new("ctrl-n", Down, Some("TextInput")),
        KeyBinding::new("cmd-left", LineStart, Some("TextInput")),
        KeyBinding::new("cmd-right", LineEnd, Some("TextInput")),
        KeyBinding::new("cmd-up", Home, Some("TextInput")),
        KeyBinding::new("cmd-down", End, Some("TextInput")),
        // Like the kills, ctrl-a/ctrl-e are paragraph motion in AppKit
        // (`moveToBeginningOfParagraph:`, which stays put at a start); the row
        // ends belong to cmd-left/right. alt-up/alt-down are the stepping
        // pair (`moveParagraphBackward:`) that keeps going from a start.
        KeyBinding::new("ctrl-a", ParagraphStart, Some("TextInput")),
        KeyBinding::new("ctrl-e", ParagraphEnd, Some("TextInput")),
        KeyBinding::new("alt-up", ParagraphBackward, Some("TextInput")),
        KeyBinding::new("alt-down", ParagraphForward, Some("TextInput")),
        KeyBinding::new("shift-cmd-left", SelectToLineStart, Some("TextInput")),
        KeyBinding::new("shift-cmd-right", SelectToLineEnd, Some("TextInput")),
        KeyBinding::new("cmd-shift-up", SelectToStart, Some("TextInput")),
        KeyBinding::new("cmd-shift-down", SelectToEnd, Some("TextInput")),
        KeyBinding::new("ctrl-shift-a", SelectToParagraphStart, Some("TextInput")),
        KeyBinding::new("ctrl-shift-e", SelectToParagraphEnd, Some("TextInput")),
        KeyBinding::new("ctrl-shift-b", SelectLeft, Some("TextInput")),
        KeyBinding::new("ctrl-shift-f", SelectRight, Some("TextInput")),
        KeyBinding::new("ctrl-shift-p", SelectUp, Some("TextInput")),
        KeyBinding::new("ctrl-shift-n", SelectDown, Some("TextInput")),
        KeyBinding::new("alt-shift-up", SelectParagraphBackward, Some("TextInput")),
        KeyBinding::new("alt-shift-down", SelectParagraphForward, Some("TextInput")),
        // AppKit's ctrl-shift-left/right select to the row ends
        // (`moveToLeftEndOfLineAndModifySelection:`); word-wise selection on
        // ctrl-shift is the Windows and Linux convention, bound below.
        KeyBinding::new("ctrl-shift-left", SelectToLineStart, Some("TextInput")),
        KeyBinding::new("ctrl-shift-right", SelectToLineEnd, Some("TextInput")),
    ]);

    // The chords Windows and the Linux desktops share: word motion on ctrl,
    // the line ends on Home/End, and the document ends one modifier up.
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("home", LineStart, Some("TextInput")),
        KeyBinding::new("end", LineEnd, Some("TextInput")),
        KeyBinding::new("shift-home", SelectToLineStart, Some("TextInput")),
        KeyBinding::new("shift-end", SelectToLineEnd, Some("TextInput")),
        KeyBinding::new("ctrl-home", Home, Some("TextInput")),
        KeyBinding::new("ctrl-end", End, Some("TextInput")),
        KeyBinding::new("ctrl-shift-home", SelectToStart, Some("TextInput")),
        KeyBinding::new("ctrl-shift-end", SelectToEnd, Some("TextInput")),
        KeyBinding::new("ctrl-backspace", DeleteToPreviousWord, Some("TextInput")),
        KeyBinding::new("ctrl-delete", DeleteToNextWord, Some("TextInput")),
        KeyBinding::new("ctrl-left", MoveToPreviousWord, Some("TextInput")),
        KeyBinding::new("ctrl-right", MoveToNextWord, Some("TextInput")),
        KeyBinding::new("ctrl-shift-left", SelectToPreviousWord, Some("TextInput")),
        KeyBinding::new("ctrl-shift-right", SelectToNextWord, Some("TextInput")),
        // The redo chord those platforms carry alongside ctrl-shift-z.
        KeyBinding::new("ctrl-y", Redo, Some("TextInput")),
    ]);
}
