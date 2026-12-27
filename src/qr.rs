//! QR codes for the terminal.

use qrcode::{Color, EcLevel, QrCode};

/// Light modules around the code (the standard asks for four; two scan fine and
/// keep a join link within an 80x24 terminal).
const QUIET: usize = 2;

/// `text` as a QR code, two modules per character cell: light modules are drawn,
/// dark ones left blank, so it wants a light foreground on a dark background.
pub fn lines(text: &str) -> anyhow::Result<Vec<String>> {
    let code = QrCode::with_error_correction_level(text, EcLevel::L)?;
    let n = code.width();
    let light = |x: usize, y: usize| {
        let inside = (QUIET..QUIET + n).contains(&x) && (QUIET..QUIET + n).contains(&y);
        !inside || code[(x - QUIET, y - QUIET)] == Color::Light
    };
    let side = n + 2 * QUIET;
    Ok((0..side)
        .step_by(2)
        .map(|y| {
            (0..side)
                .map(|x| match (light(x, y), y + 1 < side && light(x, y + 1)) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                })
                .collect()
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_link_fits_a_small_terminal() {
        let l = lines("https://adb.example.com/join#ABCD-EFGH-JKLM-NPQR").unwrap();
        assert!(l.len() <= 18, "{} rows", l.len());
        assert!(l.iter().all(|r| r.chars().count() == l[0].chars().count()));
        // A quiet border all around, then the finder pattern's dark edge.
        assert!(l[0].chars().all(|c| c == '█'));
        // The size is odd, so the last row is only half a cell high.
        let (last, rows) = l.split_last().unwrap();
        assert!(
            rows.iter()
                .all(|r| r.starts_with("██") && r.ends_with("██"))
        );
        assert!(last.chars().all(|c| c == '▀'));
        assert!(l[1].starts_with("██ "));
    }
}
