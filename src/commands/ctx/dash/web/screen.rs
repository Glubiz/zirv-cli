//! A pane's vt100 screen as colour runs plus the cursor, for the browser's live view.
use serde_json::{Value, json};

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

#[cfg(test)]
mod tests {
    use super::*;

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
