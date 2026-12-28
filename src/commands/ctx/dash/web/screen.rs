//! A pane's vt100 screen as colour runs plus the cursor, for the browser's live view, and the
//! re-clean of such a frame received from another dashboard.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::control_sock::wire::MAX_SCREEN_FRAME;

const BOLD: u8 = 1;
const DIM: u8 = 2;
const ITALIC: u8 = 4;
const UNDERLINE: u8 = 8;
const INVERSE: u8 = 16;

type Style = (Value, Value, u8);

fn colour(c: vt100::Color) -> Value {
    match c {
        vt100::Color::Default => Value::Null,
        vt100::Color::Idx(i) => json!(i),
        vt100::Color::Rgb(r, g, b) => json!(format!("{r:02x}{g:02x}{b:02x}")),
    }
}

/// One frame: `{rows, cols, cursor: {row, col, hidden}, lines: [[[text, fg, bg, flags], ...]]}`.
/// `fg`/`bg` are `null` (default), a palette index or an `rrggbb` string; `flags` is a bit set
/// (1 bold, 2 dim, 4 italic, 8 underline, 16 inverse). Trailing default-styled blanks are cut.
pub(in crate::commands::ctx::dash) fn frame(screen: &vt100::Screen) -> String {
    let (rows, cols) = screen.size();
    let mut lines: Vec<Value> = Vec::with_capacity(usize::from(rows));
    for row in 0..rows {
        let mut runs: Vec<(String, Style)> = Vec::new();
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut flags = 0;
            for (on, bit) in [
                (cell.bold(), BOLD),
                (cell.dim(), DIM),
                (cell.italic(), ITALIC),
                (cell.underline(), UNDERLINE),
                (cell.inverse(), INVERSE),
            ] {
                if on {
                    flags |= bit;
                }
            }
            let style = (colour(cell.fgcolor()), colour(cell.bgcolor()), flags);
            let text = if cell.has_contents() {
                cell.contents()
            } else {
                " "
            };
            match runs.last_mut() {
                Some((run, run_style)) if *run_style == style => run.push_str(text),
                _ => runs.push((text.to_string(), style)),
            }
        }
        if let Some((text, (Value::Null, Value::Null, 0))) = runs.last_mut() {
            let kept = text.trim_end_matches(' ').len();
            text.truncate(kept);
            if text.is_empty() {
                runs.pop();
            }
        }
        lines.push(Value::Array(
            runs.into_iter()
                .map(|(text, (fg, bg, flags))| json!([text, fg, bg, flags]))
                .collect(),
        ));
    }
    let (row, col) = screen.cursor_position();
    json!({
        "rows": rows,
        "cols": cols,
        "cursor": {"row": row, "col": col, "hidden": screen.hide_cursor()},
        "lines": lines,
    })
    .to_string()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    rows: u16,
    cols: u16,
    cursor: Cursor,
    lines: Vec<Vec<Run>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    row: u16,
    col: u16,
    hidden: bool,
}

/// `[text, fg, bg, flags]`.
#[derive(Serialize, Deserialize)]
struct Run(String, Option<Colour>, Option<Colour>, u8);

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Colour {
    Idx(u8),
    Rgb(String),
}

/// The page builds CSS from an `rrggbb` string, so nothing else may pass.
fn is_clean_colour(colour: &Option<Colour>) -> bool {
    match colour {
        Some(Colour::Rgb(hex)) => {
            hex.len() == 6 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        _ => true,
    }
}

/// Another dashboard's frame, checked against the schema [`frame`] writes and serialised again
/// here, so none of the sender's bytes reach the page's event stream. `None` refuses it.
pub(in crate::commands::ctx::dash) fn clean_foreign(raw: &str) -> Option<String> {
    if raw.len() > MAX_SCREEN_FRAME {
        return None;
    }
    let frame: Frame = serde_json::from_str(raw).ok()?;
    let shaped = frame.lines.len() == usize::from(frame.rows)
        && frame.cursor.row < frame.rows.max(1)
        && frame.cursor.col <= frame.cols
        && frame.lines.iter().all(|runs| {
            runs.len() <= usize::from(frame.cols)
                && runs.iter().all(|Run(text, fg, bg, flags)| {
                    !text.chars().any(char::is_control)
                        && is_clean_colour(fg)
                        && is_clean_colour(bg)
                        && *flags <= (BOLD | DIM | ITALIC | UNDERLINE | INVERSE)
                })
        });
    if !shaped {
        return None;
    }
    serde_json::to_string(&frame).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_run(text: &str, fg: Value, flags: u32) -> String {
        json!({
            "rows": 1,
            "cols": 4,
            "cursor": {"row": 0, "col": 0, "hidden": false},
            "lines": [[[text, fg, null, flags]]],
        })
        .to_string()
    }

    #[test]
    fn a_local_frame_survives_the_foreign_re_clean_unchanged() {
        let mut parser = vt100::Parser::new(3, 20, 0);
        parser.process(
            "\x1b[1;31mred\x1b[0m \x1b[7minv\x1b[0m\r\n\x1b[38;2;1;2;3mrgb\x1b[0m \u{6f22}\u{5b57}"
                .as_bytes(),
        );
        let local = frame(parser.screen());
        let cleaned = clean_foreign(&local).expect("accepted");
        let value = |text: &str| serde_json::from_str::<Value>(text).expect("json");
        assert_eq!(value(&cleaned), value(&local));
    }

    #[test]
    fn a_foreign_frame_with_a_bad_shape_colour_flag_or_control_is_refused() {
        assert!(clean_foreign(&one_run("ok", json!("0a0b0c"), 31)).is_some());
        let good: Value = serde_json::from_str(&one_run("ok", Value::Null, 0)).expect("json");
        let with = |pointer: &str, value: Value| {
            let mut doc = good.clone();
            *doc.pointer_mut(pointer).expect("field") = value;
            doc.to_string()
        };
        let mut extra = good.clone();
        extra["extra"] = json!(1);
        let cases = [
            extra.to_string(),
            one_run("ok", json!("red;background:url(x)"), 0),
            one_run("ok", json!("#fff"), 0),
            one_run("ok", json!("ABCDEF"), 0),
            one_run("ok", json!(256), 0),
            one_run("ok", Value::Null, 99),
            one_run("a\u{1b}[31m", Value::Null, 0),
            one_run("a\u{85}", Value::Null, 0),
            one_run("a\r", Value::Null, 0),
            one_run(&"a".repeat(MAX_SCREEN_FRAME), Value::Null, 0),
            with("/rows", json!(2)),
            with("/cursor/row", json!(1)),
            with("/cursor/col", json!(5)),
            with("/cols", json!(0)),
        ];
        for case in cases {
            assert!(clean_foreign(&case).is_none(), "{case:.200}");
        }
    }

    #[test]
    fn a_foreign_frame_at_the_size_cap_is_accepted_and_one_byte_over_is_not() {
        let base = one_run("", Value::Null, 0).len();
        let at = one_run(&"a".repeat(MAX_SCREEN_FRAME - base), Value::Null, 0);
        assert_eq!(at.len(), MAX_SCREEN_FRAME);
        assert!(clean_foreign(&at).is_some());
        let over = one_run(&"a".repeat(MAX_SCREEN_FRAME - base + 1), Value::Null, 0);
        assert!(clean_foreign(&over).is_none());
    }

    /// Asserts that the host would accept what an owner serialises for this program output.
    fn assert_survives_the_re_clean(output: &[u8]) {
        let mut parser = vt100::Parser::new(4, 10, 0);
        parser.process(output);
        let local = frame(parser.screen());
        let cleaned =
            clean_foreign(&local).unwrap_or_else(|| panic!("refused for {output:?}: {local:?}"));
        let value = |text: &str| serde_json::from_str::<Value>(text).expect("json");
        assert_eq!(value(&cleaned), value(&local), "{output:?}");
    }

    #[test]
    fn unicode_bidi_and_edge_cursor_frames_survive_the_re_clean() {
        for output in [
            "\u{202e}abc\u{202c} \u{2067}x\u{2069} e\u{301} \u{200b} \u{1f469}\u{200d}\u{1f4bb}",
            "0123456789",
            "012345678\u{6f22}",
            "\x1b[99;99Hz",
            "\x1b[2;3r\x1b[?6h\x1b[99;99H\n\n",
            "\x1b[?25l\x1b[4;10Hab",
        ] {
            assert_survives_the_re_clean(output.as_bytes());
        }
    }

    #[test]
    fn every_single_byte_of_program_output_survives_the_re_clean() {
        for byte in 0..=u8::MAX {
            assert_survives_the_re_clean(&[b'a', byte, b'b']);
        }
    }

    #[test]
    fn mixed_output_and_resizes_never_make_a_frame_the_host_refuses() {
        const PIECES: [&str; 18] = [
            "a",
            " ",
            "\u{6f22}",
            "e\u{301}",
            "\u{200b}",
            "\r",
            "\n",
            "\t",
            "\x08",
            "\x7f",
            "\x1b[1;31;48;5;200m",
            "\x1b[0m",
            "\x1b[99;99H",
            "\x1b[2;3r",
            "\x1b[?6h",
            "\x1b[?1049h",
            "\x1b[K",
            "\x1b[3@",
        ];
        let mut seed = 0x2545_f491_u64;
        let mut roll = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        for _ in 0..200 {
            let mut parser = vt100::Parser::new(4, 10, 0);
            for _ in 0..60 {
                if roll(20) == 0 {
                    let (rows, cols) = (2 + roll(4) as u16, 2 + roll(10) as u16);
                    parser.screen_mut().set_size(rows, cols);
                }
                parser.process(PIECES[roll(PIECES.len())].as_bytes());
                let local = frame(parser.screen());
                assert!(clean_foreign(&local).is_some(), "{local:?}");
            }
        }
    }

    #[test]
    fn a_foreign_frame_cannot_inject_an_sse_event() {
        let good = one_run("ok", Value::Null, 0);
        assert!(clean_foreign(&format!("{good}\n\nevent: stopped\ndata: {{}}")).is_none());
        assert!(clean_foreign(&one_run("a\n\nevent: stopped", Value::Null, 0)).is_none());
        // Raw newlines that are only JSON whitespace never survive the re-serialisation.
        let spaced = good.replace(",", ",\r\n\n");
        let cleaned = clean_foreign(&spaced).expect("accepted");
        assert!(!cleaned.contains(['\n', '\r']), "{cleaned}");
    }

    #[test]
    fn vt100_screen_serialises_colour_runs_and_cursor() {
        let mut parser = vt100::Parser::new(3, 12, 0);
        parser.process(b"\x1b[1;31mred\x1b[0m plain\r\n\x1b[38;2;1;2;3mrgb\x1b[0m\x1b[3;5H");
        let doc: Value = serde_json::from_str(&frame(parser.screen())).expect("json");
        assert_eq!(doc["rows"], 3);
        assert_eq!(doc["cols"], 12);
        assert_eq!(doc["lines"][0][0], json!(["red", 1, null, BOLD]));
        assert_eq!(
            doc["lines"][0][1],
            json!([" plain", null, null, 0]),
            "trailing blanks are cut"
        );
        assert_eq!(doc["lines"][1][0], json!(["rgb", "010203", null, 0]));
        assert_eq!(doc["lines"][2], json!([]), "an empty row has no runs");
        assert_eq!(doc["cursor"], json!({"row": 2, "col": 4, "hidden": false}));
    }
}
