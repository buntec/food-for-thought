//! QR codes for the address of the reader. The browser and the terminal show
//! the same one, always dark on light, as many scanners can't read the inverse.
use qrcodegen::{QrCode, QrCodeEcc};

/// Light modules that scanners need on each side.
const MARGIN: i32 = 4;

/// The modules from top to bottom, `1` for dark and `0` for light, without the
/// margin. None if the text is too long for a QR code.
pub(crate) fn rows(text: &str) -> Option<Vec<String>> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let row = |y| {
        (0..code.size())
            .map(|x| if code.get_module(x, y) { '1' } else { '0' })
            .collect()
    };
    Some((0..code.size()).map(row).collect())
}

/// Draws two rows per line of text. The colors are from the part of the palette
/// that terminal themes leave alone, so a dark theme can't invert the code.
pub(crate) fn terminal(rows: &[String]) -> String {
    let size = rows.len() as i32;
    let is_dark = |x: i32, y: i32| {
        let row = usize::try_from(y).ok().and_then(|y| rows.get(y));
        let module = usize::try_from(x).ok().zip(row);
        module.is_some_and(|(x, row)| row.as_bytes().get(x) == Some(&b'1'))
    };
    let mut text = String::new();
    for y in (-MARGIN..size + MARGIN).step_by(2) {
        text.push_str("\x1b[38;5;16;48;5;231m");
        for x in -MARGIN..size + MARGIN {
            text.push(match (is_dark(x, y), is_dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        text.push_str("\x1b[0m\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://laptop.tail1234.ts.net:8443";

    /// Reads a code like a camera, from dark and light modules.
    fn scan(modules: &[Vec<bool>]) -> String {
        const SCALE: usize = 4;
        let (width, height) = (modules[0].len() * SCALE, modules.len() * SCALE);
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
            if modules[y / SCALE][x / SCALE] {
                0
            } else {
                255
            }
        });
        let grids = image.detect_grids();
        assert_eq!(grids.len(), 1);
        grids[0].decode().unwrap().1
    }

    #[test]
    fn the_terminal_shows_a_code_with_only_the_url() {
        let rows = rows(URL).unwrap();
        let text = terminal(&rows);
        let mut modules = Vec::new();
        for line in text.lines() {
            let line = line.strip_prefix("\x1b[38;5;16;48;5;231m").unwrap();
            let line = line.strip_suffix("\x1b[0m").unwrap();
            modules.push(line.chars().map(|c| "█▀".contains(c)).collect());
            modules.push(line.chars().map(|c| "█▄".contains(c)).collect());
        }
        assert_eq!(scan(&modules), URL);
        // The same modules as in the browser, inside the margin.
        for (y, row) in rows.iter().enumerate() {
            let shown: String = modules[y + 4][4..4 + rows.len()]
                .iter()
                .map(|&dark| if dark { '1' } else { '0' })
                .collect();
            assert_eq!(&shown, row);
        }
        // Fits beside nothing else in a narrow terminal.
        assert!(modules[0].len() <= 45);
    }

    #[test]
    fn text_can_be_too_long() {
        assert!(rows(&"a".repeat(5000)).is_none());
    }
}
