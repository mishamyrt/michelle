use std::path::PathBuf;

use crate::theme::{SelectionColors, Theme};
use gpui::{
    ClipboardEntry, ClipboardItem, Context, Entity, EntityInputHandler, ExternalPaths, Image,
    ImageFormat, Pixels, Render, TestAppContext, TextRun, Window, div, font, hsla, prelude::*, px,
};

use super::TokenClass;
use super::navigation::visual_row_count;
use super::{
    DeleteToLineEnd, DeleteToLineStart, DeleteToParagraphEnd, FieldMode, SearchPaint, TextInput,
    cursor_should_be_visible, input_text_runs, media_paste_entries, next_word_boundary,
    pasted_text_for_mode, previous_word_boundary, single_line_scroll, word_range_at,
};

struct InputHarness {
    input: Entity<TextInput>,
    width: Pixels,
    text_size: Pixels,
    line_height: Pixels,
}

impl Render for InputHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(self.width)
            .text_size(self.text_size)
            .line_height(self.line_height)
            .child(self.input.clone())
    }
}

fn setup_input<'a>(
    cx: &'a mut TestAppContext,
    content: &str,
    width: Pixels,
) -> (Entity<TextInput>, &'a mut gpui::VisualTestContext) {
    cx.update(super::init_keys);
    let content = content.to_owned();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).multi_line().auto_height();
            input.set_content(content, cx);
            input
        });
        InputHarness {
            input,
            width,
            text_size: px(13.5),
            line_height: px(22.0),
        }
    });
    let input = cx.read_entity(&harness, |harness, _| harness.input.clone());
    cx.update(|window, cx| window.focus(&input.read(cx).focus(), cx));
    cx.run_until_parked();
    (input, cx)
}

#[gpui::test]
fn auto_height_input_inherits_changing_content_metrics(cx: &mut TestAppContext) {
    cx.update(super::init_keys);
    let draft = "Editable prompt line\n".repeat(30);
    let content = draft.clone();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).multi_line().auto_height();
            input.set_content(content, cx);
            let end = input.content().len();
            input.select_range(end..end, cx);
            input
        });
        InputHarness {
            input,
            width: px(300.0),
            text_size: px(13.5),
            line_height: px(22.0),
        }
    });
    let input = cx.read_entity(&harness, |harness, _| harness.input.clone());
    for (text_size, line_height) in [(13.5, 22.0), (24.0, 36.0)] {
        cx.update(|_, cx| {
            harness.update(cx, |harness, cx| {
                harness.text_size = px(text_size);
                harness.line_height = px(line_height);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.read_entity(&input, |input, _| {
            assert_eq!(
                input.last_layout.as_ref().unwrap().line_height(),
                px(line_height)
            );
            assert_eq!(input.content(), draft);
            assert!(input.scroll_handle.max_offset().y > px(0.0));
            assert!(
                (input.scroll_handle.offset().y + input.scroll_handle.max_offset().y).abs()
                    <= px(0.5)
            );
        });
    }
}

#[gpui::test]
fn ordinary_text_fields_keep_large_pastes_inline(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "", px(300.));
    let pasted = "x".repeat(4_000);
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(pasted.clone())));
    cx.simulate_keystrokes("cmd-v");
    cx.read_entity(&input, |input, _| assert_eq!(input.content(), pasted));
}

#[gpui::test]
fn shift_enter_inserts_a_newline_at_the_caret(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "hello world", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(5..5, cx)));

    cx.simulate_keystrokes("shift-enter");

    cx.read_entity(&input, |input, _| {
        assert_eq!(input.content(), "hello\n world");
        assert_eq!(input.cursor(), 6);
    });
}

#[gpui::test]
fn vertical_arrows_keep_the_original_column_across_short_lines(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "abcdef\nx\nabcdef", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(5..5, cx)));

    cx.simulate_keystrokes("down");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 8));

    cx.simulate_keystrokes("down");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 14));

    cx.simulate_keystrokes("up");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 8));
}

#[gpui::test]
fn vertical_arrows_advance_across_soft_wrap_boundaries(cx: &mut TestAppContext) {
    let text = "one two three four five six seven eight nine ten eleven twelve";
    let (input, cx) = setup_input(cx, text, px(90.));
    cx.read_entity(&input, |input, _| {
        assert!(
            visual_row_count(input.last_layout.as_ref().unwrap()) >= 3,
            "fixture must wrap across at least three visual rows"
        );
    });
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(0..0, cx)));

    cx.simulate_keystrokes("down");
    let first_boundary = cx.read_entity(&input, |input, _| input.cursor());
    assert!(first_boundary > 0);

    cx.simulate_keystrokes("down");
    cx.read_entity(&input, |input, _| {
        assert!(
            input.cursor() > first_boundary,
            "the wrap-boundary affinity must not leave the caret stuck"
        );
    });
}

#[gpui::test]
fn shift_arrows_extend_by_one_rendered_row(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "abcdef\nx\nabcdef", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(5..5, cx)));

    // The short middle row clamps the column, and the goal survives it.
    cx.simulate_keystrokes("shift-down");
    cx.read_entity(&input, |input, _| assert_eq!(input.selected_range, 5..8));

    cx.simulate_keystrokes("shift-down");
    cx.read_entity(&input, |input, _| assert_eq!(input.selected_range, 5..14));
}

#[gpui::test]
fn shift_arrows_past_the_end_row_take_the_rest_of_the_field(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "abcdef\nx\nabcdef", px(300.));

    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(5..5, cx)));
    cx.simulate_keystrokes("shift-up");
    cx.read_entity(&input, |input, _| assert_eq!(input.selected_range, 0..5));

    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(14..14, cx)));
    cx.simulate_keystrokes("shift-down");
    cx.read_entity(&input, |input, _| assert_eq!(input.selected_range, 14..15));
}

#[gpui::test]
fn the_line_ends_are_the_row_ends_not_the_field_ends(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "abcdef\nx\nabcdef", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(12..12, cx)));

    cx.update(|_, cx| input.update(cx, |input, cx| input.move_to_row_edge(false, false, cx)));
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 9));

    cx.update(|_, cx| input.update(cx, |input, cx| input.move_to_row_edge(true, false, cx)));
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 15));
}

#[gpui::test]
fn a_soft_wrapped_row_has_its_own_ends(cx: &mut TestAppContext) {
    let text = "one two three four five six seven eight nine ten eleven twelve";
    let (input, cx) = setup_input(cx, text, px(90.));
    cx.read_entity(&input, |input, _| {
        assert!(
            visual_row_count(input.last_layout.as_ref().unwrap()) >= 3,
            "fixture must wrap across at least three visual rows"
        );
    });
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(0..0, cx)));

    cx.update(|_, cx| input.update(cx, |input, cx| input.move_to_row_edge(true, false, cx)));
    cx.read_entity(&input, |input, _| {
        let cursor = input.cursor();
        assert!(
            cursor > 0 && cursor < text.len(),
            "the end of a wrapped row is not the end of the field, got {cursor}"
        );
    });
}

#[gpui::test]
fn paragraph_motion_steps_between_the_line_breaks(cx: &mut TestAppContext) {
    // "first" 0..5, break at 5, "second" 6..12, break at 12, "third" 13..18.
    let (input, cx) = setup_input(cx, "first\nsecond\nthird", px(300.));

    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(9..9, cx)));
    cx.read_entity(&input, |input, _| {
        assert_eq!(input.paragraph_start_offset(), 6);
        assert_eq!(input.paragraph_end_offset(), 12);
    });

    // Already parked on an end, the chord has to keep going.
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(6..6, cx)));
    cx.read_entity(&input, |input, _| {
        assert_eq!(input.paragraph_start_offset(), 0)
    });

    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(12..12, cx)));
    cx.read_entity(&input, |input, _| {
        assert_eq!(input.paragraph_end_offset(), 18)
    });
}

#[gpui::test]
fn killing_to_the_line_end_stops_there_and_then_takes_the_break(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "first\nsecond", px(300.));

    // Both the row kill (cmd-delete) and the paragraph kill (ctrl-k)
    // behave the same on an unwrapped line.
    for paragraph_kill in [false, true] {
        let kill = |input: &mut TextInput, window: &mut Window, cx: &mut Context<TextInput>| {
            if paragraph_kill {
                input.delete_to_paragraph_end(&DeleteToParagraphEnd, window, cx);
            } else {
                input.delete_to_line_end(&DeleteToLineEnd, window, cx);
            }
        };
        cx.update(|_, cx| input.update(cx, |input, cx| input.set_content("first\nsecond", cx)));
        cx.run_until_parked();
        cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(2..2, cx)));
        cx.update(|window, cx| input.update(cx, |input, cx| kill(input, window, cx)));
        cx.read_entity(&input, |input, _| assert_eq!(input.content(), "fi\nsecond"));

        // Standing on the break itself, the kill joins the next line up.
        cx.update(|window, cx| input.update(cx, |input, cx| kill(input, window, cx)));
        cx.read_entity(&input, |input, _| assert_eq!(input.content(), "fisecond"));
    }
}

#[gpui::test]
fn the_paragraph_kill_ignores_a_soft_wrap(cx: &mut TestAppContext) {
    let text = "one two three four five six seven eight nine ten\nlast";
    let (input, cx) = setup_input(cx, text, px(90.));
    cx.read_entity(&input, |input, _| {
        assert!(
            visual_row_count(input.last_layout.as_ref().unwrap()) >= 4,
            "fixture must soft-wrap the first paragraph"
        );
    });
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(4..4, cx)));

    // cmd-delete is row-scoped and stops at the wrap.
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.delete_to_line_end(&DeleteToLineEnd, window, cx);
        })
    });
    cx.read_entity(&input, |input, _| {
        assert!(input.content().starts_with("one "));
        assert!(
            input.content().len() > "one \nlast".len(),
            "the row kill must leave the rest of the paragraph: {:?}",
            input.content()
        );
    });

    // ctrl-k is paragraph-scoped and runs to the hard break.
    cx.update(|_, cx| input.update(cx, |input, cx| input.set_content(text, cx)));
    cx.run_until_parked();
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(4..4, cx)));
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.delete_to_paragraph_end(&DeleteToParagraphEnd, window, cx);
        })
    });
    cx.read_entity(&input, |input, _| assert_eq!(input.content(), "one \nlast"));
}

#[gpui::test]
fn a_row_kill_without_a_current_layout_stops_at_the_hard_break(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "first\nsecond", px(300.));

    // Replace the content and kill before the next paint: the stale layout
    // must not send the kill to the start of the field.
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_content("first\nsecond\nthird", cx);
            input.select_range(9..9, cx);
            assert_ne!(
                input.last_layout.as_ref().unwrap().len(),
                input.content.len()
            );
            input.delete_to_line_start(&DeleteToLineStart, window, cx);
        })
    });
    cx.read_entity(&input, |input, _| {
        assert_eq!(input.content(), "first\nond\nthird")
    });
}

#[gpui::test]
fn ctrl_a_stops_at_the_paragraph_start_while_alt_up_keeps_stepping(cx: &mut TestAppContext) {
    // "first" 0..5, break at 5, "second" 6..12.
    let (input, cx) = setup_input(cx, "first\nsecond\nthird", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(9..9, cx)));

    cx.simulate_keystrokes("ctrl-a");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 6));
    cx.simulate_keystrokes("ctrl-a");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 6));

    cx.simulate_keystrokes("alt-up");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 0));

    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(9..9, cx)));
    cx.simulate_keystrokes("ctrl-e");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 12));
    cx.simulate_keystrokes("ctrl-e");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 12));
    cx.simulate_keystrokes("alt-down");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 18));
}

#[gpui::test]
fn the_emacs_line_chords_reach_the_paragraph_ends_across_a_soft_wrap(cx: &mut TestAppContext) {
    let text = "one two three four five six seven eight nine ten\nlast";
    let (input, cx) = setup_input(cx, text, px(90.));
    let break_at = text.find('\n').unwrap();
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(4..4, cx)));

    cx.simulate_keystrokes("ctrl-e");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), break_at));

    cx.simulate_keystrokes("ctrl-a");
    cx.read_entity(&input, |input, _| assert_eq!(input.cursor(), 0));

    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(4..4, cx)));
    cx.simulate_keystrokes("ctrl-shift-e");
    cx.read_entity(&input, |input, _| {
        assert_eq!(input.selected_range, 4..break_at)
    });

    // cmd-right stays on the rendered row.
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(0..0, cx)));
    cx.simulate_keystrokes("cmd-right");
    cx.read_entity(&input, |input, _| {
        assert!(input.cursor() > 0 && input.cursor() < break_at);
    });
}

#[test]
fn image_and_file_first_clipboards_become_attachments() {
    let image = Image {
        format: ImageFormat::Png,
        bytes: vec![1, 2, 3],
        id: 7,
    };
    let image_clipboard = ClipboardItem::new_image(&image);
    assert!(matches!(
        media_paste_entries(&image_clipboard).as_deref(),
        Some([ClipboardEntry::Image(found)]) if found == &image
    ));

    let paths = ExternalPaths(vec![PathBuf::from("/tmp/reference.png")].into());
    let file_clipboard = ClipboardItem {
        entries: vec![
            ClipboardEntry::ExternalPaths(paths.clone()),
            ClipboardEntry::from("/tmp/reference.png".to_owned()),
        ],
    };
    assert!(matches!(
        media_paste_entries(&file_clipboard).as_deref(),
        Some([ClipboardEntry::ExternalPaths(found)]) if found == &paths
    ));
}

#[test]
fn text_first_clipboard_keeps_text_paste_priority() {
    let clipboard = ClipboardItem {
        entries: vec![
            ClipboardEntry::from("keep this text".to_owned()),
            ClipboardEntry::Image(Image {
                format: ImageFormat::Png,
                bytes: vec![1, 2, 3],
                id: 8,
            }),
        ],
    };
    assert!(media_paste_entries(&clipboard).is_none());
}

#[test]
fn multi_line_paste_keeps_line_breaks() {
    assert_eq!(
        pasted_text_for_mode(FieldMode::MultiLine, "first\r\nsecond\rthird\nfourth"),
        "first\nsecond\nthird\nfourth"
    );
    // A one-line field is still one line.
    assert_eq!(
        pasted_text_for_mode(FieldMode::SingleLine, "first\r\nsecond"),
        "first  second"
    );
}

#[gpui::test]
fn escape_clears_an_opted_in_field_first(cx: &mut TestAppContext) {
    cx.update(super::init_keys);
    let (harness, cx) = cx.add_window_view(|window, cx| {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).clear_on_escape();
            input.set_content("abc", cx);
            input
        });
        InputHarness {
            input,
            width: px(300.),
            text_size: px(13.5),
            line_height: px(22.0),
        }
    });
    let input = cx.read_entity(&harness, |harness, _| harness.input.clone());
    cx.update(|window, cx| window.focus(&input.read(cx).focus(), cx));
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");

    cx.read_entity(&input, |input, _| assert_eq!(input.content(), ""));
}

#[gpui::test]
fn escape_leaves_a_field_that_did_not_opt_in(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "abc", px(300.));

    cx.simulate_keystrokes("escape");

    cx.read_entity(&input, |input, _| assert_eq!(input.content(), "abc"));
}

/// Type each string in sequence at `at`, advancing the caret, the way
/// keystrokes arrive: record first, then apply the splice.
#[test]
fn word_navigation_matches_native_text_inputs() {
    let text = "hello, world  👋";

    assert_eq!(next_word_boundary(text, 0), 5);
    assert_eq!(next_word_boundary(text, 5), 6);
    assert_eq!(next_word_boundary(text, 6), 12);
    assert_eq!(next_word_boundary(text, 12), text.len());

    assert_eq!(previous_word_boundary(text, text.len()), 14);
    assert_eq!(previous_word_boundary(text, 14), 7);
    assert_eq!(previous_word_boundary(text, 7), 5);
    assert_eq!(previous_word_boundary(text, 5), 0);
}

#[test]
fn double_click_ranges_follow_unicode_word_boundaries() {
    let text = "hello,  world 👋";

    assert_eq!(word_range_at(text, 1), 0..5);
    assert_eq!(word_range_at(text, 5), 5..6);
    assert_eq!(word_range_at(text, 6), 6..8);
    assert_eq!(word_range_at(text, 9), 8..13);
    assert_eq!(word_range_at(text, 14), 14..text.len());
    assert_eq!(word_range_at(text, text.len()), text.len()..text.len());
}

/// ASCII keeps UTF-16 and UTF-8 offsets in step, so composing after it has
/// to land exactly where it always did.
#[gpui::test]
fn ime_composition_after_ascii_keeps_its_caret(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "hi", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(2..2, cx)));

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "k", Some(1..1), window, cx);
        })
    });

    cx.read_entity(&input, |input, _| {
        assert_eq!(input.content(), "hik");
        assert_eq!(input.marked_range, Some(2..3));
        assert_eq!(input.selected_range, 3..3);
    });
}

/// Multi-byte content ahead of the composition makes UTF-16 and UTF-8
/// offsets diverge, which used to place the caret past the end of the
/// content and abort the next slice.
#[gpui::test]
fn ime_selection_stays_inside_content_after_multibyte_text(cx: &mut TestAppContext) {
    let (input, cx) = setup_input(cx, "あ", px(300.));
    cx.update(|_, cx| input.update(cx, |input, cx| input.select_range(3..3, cx)));

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "k", Some(1..1), window, cx);
        })
    });

    cx.read_entity(&input, |input, _| {
        assert_eq!(input.content(), "あk");
        assert_eq!(input.marked_range, Some(3..4));
        assert_eq!(input.selected_range, 4..4);
    });
}

#[test]
fn context_menu_keeps_cursor_visible_while_it_owns_focus() {
    assert!(cursor_should_be_visible(true, false, true, false));
    assert!(!cursor_should_be_visible(true, false, false, true));
    assert!(!cursor_should_be_visible(false, false, true, true));
}

/// Styles outside the selection keep their colours. Selected runs use both
/// selection colours, including where their boundaries cross syntax tokens.
#[test]
fn syntax_colours_and_selection_split_into_tiling_runs() {
    let selection = 4..12;
    let keyword = hsla(0.8, 0.5, 0.6, 1.0);
    let plain = hsla(0.0, 0.0, 1.0, 1.0);
    let colors = SelectionColors {
        background: hsla(0.5, 0.6, 0.5, 1.0),
        foreground: hsla(0.0, 0.0, 0.0, 1.0),
    };
    // "let" at 0..3 and "true" at 8..12, with a selection cutting across.
    let highlight = vec![(0..3, TokenClass::Keyword), (8..12, TokenClass::Literal)];
    let runs = input_text_runs(
        12,
        TextRun {
            len: 12,
            font: font(".SystemUIFont"),
            color: plain,
            background_color: None,
            underline: None,
            strikethrough: None,
        },
        Some(&selection),
        None,
        colors,
        &highlight,
        |class| match class {
            TokenClass::Keyword => keyword,
            _ => plain,
        },
        SearchPaint::none(),
    );

    assert_eq!(
        runs.iter().map(|run| run.len).sum::<usize>(),
        12,
        "runs must tile the content: {runs:?}"
    );
    // The keyword keeps its colour and stays outside the selection.
    assert_eq!(runs[0].len, 3);
    assert_eq!(runs[0].color, keyword);
    assert!(runs[0].background_color.is_none());
    let selected_len: usize = runs
        .iter()
        .filter(|run| run.background_color.is_some())
        .map(|run| {
            assert_eq!(run.background_color, Some(colors.background));
            assert_eq!(run.color, colors.foreground);
            run.len
        })
        .sum();
    assert_eq!(selected_len, selection.len());
}

#[test]
fn selection_and_ime_styles_survive_wrapped_text_run_splitting() {
    let selection = 2..8;
    let marked = 4..6;
    let runs = input_text_runs(
        10,
        TextRun {
            len: 10,
            font: font(".SystemUIFont"),
            color: hsla(0.0, 0.0, 1.0, 1.0),
            background_color: None,
            underline: None,
            strikethrough: None,
        },
        Some(&selection),
        Some(&marked),
        Theme::dark().selection,
        &[],
        |_| hsla(0.0, 0.0, 1.0, 1.0),
        SearchPaint::none(),
    );

    assert_eq!(
        runs.iter().map(|run| run.len).collect::<Vec<_>>(),
        [2, 2, 2, 2, 2]
    );
    assert_eq!(
        runs.iter()
            .map(|run| run.background_color.is_some())
            .collect::<Vec<_>>(),
        [false, true, true, true, false]
    );
    assert_eq!(
        runs.iter()
            .map(|run| run.underline.is_some())
            .collect::<Vec<_>>(),
        [false, false, true, false, false]
    );
}

/// Find washes tile with everything else, and the active match keeps its
/// own colour even while it is also the selection — otherwise navigating
/// (which selects the match) would make the current match look like any
/// drag-selection.
#[test]
fn search_match_washes_layer_under_selection_except_the_active_one() {
    let plain = hsla(0.0, 0.0, 1.0, 1.0);
    let selection_colors = SelectionColors {
        background: hsla(0.6, 1.0, 0.5, 1.0),
        foreground: hsla(0.0, 0.0, 0.0, 1.0),
    };
    let match_color = hsla(0.1, 1.0, 0.5, 0.2);
    let active_color = hsla(0.1, 1.0, 0.5, 0.5);
    let matches = vec![2..4, 8..10, 14..16];
    let active = 8..10;
    // Selection covers the active match exactly, as after find-next.
    let selection = 8..10;
    let runs = input_text_runs(
        20,
        TextRun {
            len: 20,
            font: font(".SystemUIFont"),
            color: plain,
            background_color: None,
            underline: None,
            strikethrough: None,
        },
        Some(&selection),
        None,
        selection_colors,
        &[],
        |_| plain,
        SearchPaint {
            matches: &matches,
            active: Some(&active),
            match_color,
            active_color,
        },
    );

    assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), 20);
    let background_at = |offset: usize| {
        let mut cursor = 0;
        runs.iter()
            .find_map(|run| {
                let range = cursor..cursor + run.len;
                cursor += run.len;
                range.contains(&offset).then_some(run.background_color)
            })
            .unwrap()
    };
    assert_eq!(background_at(2), Some(match_color));
    assert_eq!(background_at(8), Some(active_color));
    assert_eq!(background_at(14), Some(match_color));
    assert_eq!(background_at(6), None);
}

/// The single-line scroll follows the caret with an em of lookahead and
/// otherwise moves as little as possible.
#[test]
fn single_line_scroll_follows_the_caret() {
    use gpui::px;
    let caret = |x: f32| (px(x), px(x), px(x));

    // Text narrower than the viewport never scrolls, whatever is stale.
    assert_eq!(
        single_line_scroll(px(40.), px(200.), px(8.), px(100.), caret(100.), false),
        px(0.)
    );
    // Caret at the end of long text: the end comes into view with the
    // lookahead, which is exactly the maximum scroll.
    assert_eq!(
        single_line_scroll(px(0.), px(200.), px(8.), px(1000.), caret(1000.), false),
        px(808.)
    );
    // Caret already visible: the view holds still.
    assert_eq!(
        single_line_scroll(px(300.), px(200.), px(8.), px(1000.), caret(400.), false),
        px(300.)
    );
    // Caret left of the view: align it at the left edge.
    assert_eq!(
        single_line_scroll(px(300.), px(200.), px(8.), px(1000.), caret(250.), false),
        px(250.)
    );
    // Stale scroll past the end of shrunk text clamps back into range.
    assert_eq!(
        single_line_scroll(px(900.), px(200.), px(8.), px(400.), caret(0.), false),
        px(0.)
    );
}

/// Selections reveal their whole span when it fits; a wider partial
/// selection follows its head, and select-all holds the view still.
#[test]
fn single_line_scroll_reveals_selections_by_zed_rules() {
    use gpui::px;

    // A selection that fits scrolls just enough to show all of it.
    assert_eq!(
        single_line_scroll(
            px(0.),
            px(200.),
            px(8.),
            px(1000.),
            (px(300.), px(400.), px(400.)),
            false
        ),
        px(208.)
    );
    // A partial selection wider than the viewport tracks its head.
    assert_eq!(
        single_line_scroll(
            px(0.),
            px(200.),
            px(8.),
            px(1000.),
            (px(100.), px(600.), px(600.)),
            false
        ),
        px(408.)
    );
    // …including a reversed head extending left.
    assert_eq!(
        single_line_scroll(
            px(400.),
            px(200.),
            px(8.),
            px(1000.),
            (px(100.), px(100.), px(600.)),
            false
        ),
        px(100.)
    );
    // Select-all keeps whatever was shown, only clamped into range.
    assert_eq!(
        single_line_scroll(
            px(300.),
            px(200.),
            px(8.),
            px(1000.),
            (px(0.), px(1000.), px(1000.)),
            true
        ),
        px(300.)
    );
}
