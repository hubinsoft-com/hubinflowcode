// TUI 리뷰 모드: 변경 파일 목록 + unified diff, 줄에 코멘트, 현재 에이전트에게 일괄 전송
use hfc_client::Client;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};

const SCOPES: [&str; 3] = ["uncommitted", "turn", "branch"];

#[derive(Clone)]
pub struct DiffLine {
    pub tag: ChangeTag,
    /// 수정본 기준 줄 번호 (삭제 줄은 None)
    pub new_line: Option<usize>,
    pub text: String,
}

pub struct Review {
    pub workspace_id: u64,
    pub scope: usize,
    pub base: String,
    pub files: Vec<(String, String)>,
    pub file: usize,
    pub lines: Vec<DiffLine>,
    pub cursor: usize,
    pub comments: Vec<Value>,
    /// 코멘트 입력 중인 내용
    pub input: Option<String>,
    pub message: Option<String>,
}

pub fn diff_lines(original: &str, modified: &str) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(original, modified);
    let mut out = Vec::new();
    for group in diff.grouped_ops(3) {
        if !out.is_empty() {
            out.push(DiffLine { tag: ChangeTag::Equal, new_line: None, text: "⋯".into() });
        }
        for op in group {
            for ch in diff.iter_changes(&op) {
                out.push(DiffLine { tag: ch.tag(), new_line: ch.new_index().map(|i| i + 1), text: ch.value().trim_end_matches(['\n', '\r']).to_string() });
            }
        }
    }
    out
}

impl Review {
    pub async fn open(c: &Client, workspace_id: u64) -> anyhow::Result<Review> {
        let mut r = Review { workspace_id, scope: 0, base: String::new(), files: vec![], file: 0, lines: vec![], cursor: 0, comments: vec![], input: None, message: None };
        r.reload(c).await?;
        Ok(r)
    }

    pub async fn reload(&mut self, c: &Client) -> anyhow::Result<()> {
        let v = c.call_value("review.files", json!({ "workspace_id": self.workspace_id, "scope": SCOPES[self.scope] })).await?;
        self.base = v["base"].as_str().unwrap_or("").to_string();
        self.files = v["files"].as_array().cloned().unwrap_or_default().iter().map(|f| (f["path"].as_str().unwrap_or("").to_string(), f["status"].as_str().unwrap_or("").to_string())).collect();
        self.file = self.file.min(self.files.len().saturating_sub(1));
        self.comments = c.call_value("comment.list", json!({ "workspace_id": self.workspace_id, "state": "draft" })).await?.as_array().cloned().unwrap_or_default();
        self.load_file(c).await
    }

    pub async fn load_file(&mut self, c: &Client) -> anyhow::Result<()> {
        self.lines.clear();
        self.cursor = 0;
        let Some((path, _)) = self.files.get(self.file).cloned() else { return Ok(()) };
        let p = c.call_value("review.file", json!({ "workspace_id": self.workspace_id, "base": self.base, "path": path })).await?;
        self.lines = diff_lines(p["original"].as_str().unwrap_or(""), p["modified"].as_str().unwrap_or(""));
        self.cursor = self.lines.iter().position(|l| l.tag != ChangeTag::Equal).unwrap_or(0);
        Ok(())
    }

    pub fn path(&self) -> Option<&str> {
        self.files.get(self.file).map(|(p, _)| p.as_str())
    }

    pub fn move_cursor(&mut self, d: i32) {
        let n = self.lines.len() as i32;
        if n > 0 {
            self.cursor = (self.cursor as i32 + d).clamp(0, n - 1) as usize;
        }
    }

    /// 다음/이전 변경 덩어리로
    pub fn next_hunk(&mut self, forward: bool) {
        let idx: Vec<usize> = (0..self.lines.len()).filter(|&i| self.lines[i].tag != ChangeTag::Equal && (i == 0 || self.lines[i - 1].tag == ChangeTag::Equal)).collect();
        let next = if forward { idx.into_iter().find(|&i| i > self.cursor) } else { idx.into_iter().rev().find(|&i| i < self.cursor) };
        if let Some(i) = next {
            self.cursor = i;
        }
    }

    /// 코멘트를 달 줄 번호와 인용문. diff 가 비어 있으면(빈 새 파일 등) 1번 줄·빈 인용으로 단다
    fn anchor(&self) -> (usize, String) {
        let i = self.cursor.min(self.lines.len().saturating_sub(1));
        let Some(l) = self.lines.get(i) else { return (1, String::new()) };
        let line = l.new_line.or_else(|| self.lines[..i].iter().rev().find_map(|x| x.new_line)).unwrap_or(1);
        (line, l.text.clone())
    }

    pub async fn save_comment(&mut self, c: &Client, body: String) -> anyhow::Result<()> {
        let Some(path) = self.path().map(str::to_string) else { return Ok(()) };
        let (line, quote) = self.anchor();
        c.call_value("comment.add", json!({ "workspace_id": self.workspace_id, "path": path, "line_start": line, "line_end": line, "quote": quote, "body": body })).await?;
        self.comments = c.call_value("comment.list", json!({ "workspace_id": self.workspace_id, "state": "draft" })).await?.as_array().cloned().unwrap_or_default();
        Ok(())
    }

    pub async fn submit(&mut self, c: &Client, session_id: u64) -> anyhow::Result<usize> {
        let r = c.call_value("review.submit", json!({ "workspace_id": self.workspace_id, "session_id": session_id })).await?;
        self.comments.clear();
        Ok(r["sent"].as_u64().unwrap_or(0) as usize)
    }

    pub fn draw(&self, f: &mut ratatui::Frame, area: Rect) {
        let list_w = (area.width / 3).clamp(20, 40);
        let list = Rect { width: list_w, ..area };
        let body = Rect { x: area.x + list_w, width: area.width - list_w, ..area };
        let title = format!(" 리뷰 [{}] Tab:범위 ", SCOPES[self.scope]);
        let items: Vec<Line> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, (p, st))| {
                let color = match st.as_str() {
                    "A" | "U" => Color::Green,
                    "D" => Color::Red,
                    _ => Color::Yellow,
                };
                let n = self.comments.iter().filter(|c| c["path"] == p.as_str()).count();
                let mut l = Line::from(vec![Span::styled(format!("{st} "), Style::default().fg(color)), Span::raw(p.clone()), Span::styled(if n > 0 { format!(" 💬{n}") } else { String::new() }, Style::default().fg(Color::Yellow))]);
                if i == self.file {
                    l = l.style(Style::default().bg(Color::Rgb(4, 57, 94)));
                }
                l
            })
            .collect();
        f.render_widget(Paragraph::new(items).block(Block::default().borders(Borders::RIGHT).title(title)), list);

        let h = body.height.saturating_sub(1) as usize;
        let start = self.cursor.saturating_sub(h / 2).min(self.lines.len().saturating_sub(h));
        let path = self.path().unwrap_or("");
        let mut lines: Vec<Line> = Vec::new();
        for (i, l) in self.lines.iter().enumerate().skip(start).take(h) {
            let (sign, style) = match l.tag {
                ChangeTag::Insert => ("+", Style::default().fg(Color::Green)),
                ChangeTag::Delete => ("-", Style::default().fg(Color::Red)),
                ChangeTag::Equal => (" ", Style::default().fg(Color::Gray)),
            };
            let num = l.new_line.map(|n| format!("{n:>5} ")).unwrap_or_else(|| "      ".into());
            let commented = l.new_line.map(|n| self.comments.iter().any(|c| c["path"] == path && c["line_start"].as_u64() == Some(n as u64))).unwrap_or(false);
            let mut line = Line::from(vec![
                Span::styled(num, Style::default().fg(Color::DarkGray)),
                Span::styled(if commented { "💬" } else { "  " }, Style::default()),
                Span::styled(format!("{sign}{}", l.text), style),
            ]);
            if i == self.cursor {
                line = line.style(Style::default().add_modifier(Modifier::REVERSED));
            }
            lines.push(line);
        }
        if self.lines.is_empty() {
            lines.push(Line::from(Span::styled(if self.files.is_empty() { "변경 사항이 없습니다" } else { "(내용 없음)" }, Style::default().fg(Color::DarkGray))));
        }
        f.render_widget(Paragraph::new(lines), Rect { height: body.height.saturating_sub(1), ..body });
        let footer = match (&self.input, &self.message) {
            (Some(t), _) => Line::from(vec![Span::styled(" 코멘트: ", Style::default().fg(Color::Yellow)), Span::raw(t.clone()), Span::styled("▏ ⏎ 저장 · esc 취소", Style::default().fg(Color::DarkGray))]),
            (None, Some(m)) => Line::from(Span::styled(format!(" {m}"), Style::default().fg(Color::Green))),
            _ => Line::from(Span::styled(
                format!(" j/k 이동  n/N 변경  ]/[ 파일  c 코멘트  S 보내기({})  Tab 범위  q 닫기", self.comments.len()),
                Style::default().fg(Color::DarkGray),
            )),
        };
        f.render_widget(footer, Rect { y: body.y + body.height.saturating_sub(1), height: 1, ..body });
        if self.input.is_some() {
            // 하드웨어 커서를 입력 끝에 둔다 (한글 조합창 위치)
            let w = unicode_width(self.input.as_deref().unwrap_or(""));
            f.set_cursor_position((body.x + 9 + w as u16, body.y + body.height.saturating_sub(1)));
        }
    }
}

fn unicode_width(s: &str) -> usize {
    s.chars().map(|c| if (c as u32) >= 0x1100 && unicode_wide(c) { 2 } else { 1 }).sum()
}

fn unicode_wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_has_line_numbers() {
        let d = diff_lines("a\nb\nc\n", "a\nB\nc\nd\n");
        let ins: Vec<_> = d.iter().filter(|l| l.tag == ChangeTag::Insert).map(|l| (l.new_line, l.text.as_str())).collect();
        assert_eq!(ins, vec![(Some(2), "B"), (Some(4), "d")]);
        assert!(d.iter().any(|l| l.tag == ChangeTag::Delete && l.text == "b"));
        assert_eq!(unicode_width("한글a"), 5);
    }

    #[test]
    fn anchor_on_empty_diff_does_not_panic() {
        // 빈 새 파일: diff 줄이 없어도 1번 줄에 빈 인용으로 단다
        let mut r = Review { workspace_id: 1, scope: 0, base: String::new(), files: vec![("notes.txt".into(), "U".into())], file: 0, lines: diff_lines("", ""), cursor: 0, comments: vec![], input: None, message: None };
        assert!(r.lines.is_empty());
        assert_eq!(r.anchor(), (1, String::new()));
        r.lines = diff_lines("a\nb\n", "a\nB\n");
        r.cursor = r.lines.iter().position(|l| l.tag == ChangeTag::Insert).unwrap();
        assert_eq!(r.anchor(), (2, "B".into()));
    }
}
