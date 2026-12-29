// vt100 화면을 ratatui 버퍼에 그리는 터미널 pane 위젯
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

pub fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

/// 화면 셀을 area 안에 그린다. 와이드 문자의 연속 셀은 건너뛴다.
pub fn render_screen(screen: &vt100::Screen, area: Rect, buf: &mut Buffer) {
    let (rows, cols) = screen.size();
    let h = area.height.min(rows.get());
    let w = area.width.min(cols.get());
    for row in 0..h {
        for col in 0..w {
            let Some(cell) = screen.cell(row, col) else { continue };
            let Some(out) = buf.cell_mut((area.x + col, area.y + row)) else { continue };
            if cell.is_wide_continuation() {
                out.set_diff_option(CellDiffOption::Skip);
                continue;
            }
            out.set_diff_option(CellDiffOption::None);
            let sym = cell.contents();
            if sym.is_empty() {
                out.set_symbol(" ");
            } else {
                out.set_symbol(sym);
            }
            let mut style = Style::default().fg(color(cell.fgcolor())).bg(color(cell.bgcolor()));
            let mut m = Modifier::empty();
            if cell.bold() {
                m |= Modifier::BOLD;
            }
            if cell.dim() {
                m |= Modifier::DIM;
            }
            if cell.italic() {
                m |= Modifier::ITALIC;
            }
            if cell.underline() {
                m |= Modifier::UNDERLINED;
            }
            if cell.inverse() {
                m |= Modifier::REVERSED;
            }
            style = style.add_modifier(m);
            out.set_style(style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_korean_wide_chars() {
        let mut p = vt100::Parser::new(std::num::NonZeroU16::new(2).unwrap(), std::num::NonZeroU16::new(10).unwrap(), 0);
        p.process("한글ab".as_bytes());
        let area = Rect::new(0, 0, 10, 2);
        let mut buf = Buffer::empty(area);
        render_screen(p.screen(), area, &mut buf);
        assert_eq!(buf[(0, 0)].symbol(), "한");
        assert_eq!(buf[(2, 0)].symbol(), "글");
        assert_eq!(buf[(4, 0)].symbol(), "a");
        // 커서는 와이드 문자 폭을 반영해 6열에 있어야 한다.
        assert_eq!(p.screen().cursor_position(), (0, 6));
    }
}
