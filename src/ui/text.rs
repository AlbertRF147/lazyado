use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Minimal multiline text editor; the cursor column is a character index.
#[derive(Debug, Clone)]
pub struct TextArea {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize,
}

impl Default for TextArea {
    fn default() -> Self {
        Self::new("")
    }
}

impl TextArea {
    pub fn new(initial: &str) -> Self {
        let lines: Vec<String> = initial.split('\n').map(str::to_string).collect();
        let row = lines.len() - 1;
        let col = lines[row].chars().count();
        Self { lines, row, col }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_blank(&self) -> bool {
        self.lines.iter().all(|l| l.trim().is_empty())
    }

    fn byte(&self, col: usize) -> usize {
        let l = &self.lines[self.row];
        l.char_indices().nth(col).map_or(l.len(), |(i, _)| i)
    }

    fn len(&self) -> usize {
        self.lines[self.row].chars().count()
    }

    /// Handles editing keys. `Enter` inserts a newline only when `multiline`.
    pub fn handle(&mut self, key: KeyEvent, multiline: bool) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('a') if ctrl => self.col = 0,
            KeyCode::Char('e') if ctrl => self.col = self.len(),
            KeyCode::Char('u') if ctrl => {
                let b = self.byte(self.col);
                self.lines[self.row].replace_range(..b, "");
                self.col = 0;
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                let b = self.byte(self.col);
                self.lines[self.row].insert(b, c);
                self.col += 1;
            }
            KeyCode::Enter if multiline => {
                let b = self.byte(self.col);
                let rest = self.lines[self.row].split_off(b);
                self.row += 1;
                self.lines.insert(self.row, rest);
                self.col = 0;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    let b = self.byte(self.col - 1);
                    self.lines[self.row].remove(b);
                    self.col -= 1;
                } else if self.row > 0 {
                    let cur = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.len();
                    self.lines[self.row].push_str(&cur);
                }
            }
            KeyCode::Delete => {
                if self.col < self.len() {
                    let b = self.byte(self.col);
                    self.lines[self.row].remove(b);
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                }
            }
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.len();
                }
            }
            KeyCode::Right => {
                if self.col < self.len() {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up if self.row > 0 => {
                self.row -= 1;
                self.col = self.col.min(self.len());
            }
            KeyCode::Down if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.col = self.col.min(self.len());
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.len(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn edits_multiline_text() {
        let mut t = TextArea::default();
        for c in "héy".chars() {
            t.handle(key(KeyCode::Char(c)), true);
        }
        t.handle(key(KeyCode::Enter), true);
        t.handle(key(KeyCode::Char('x')), true);
        assert_eq!(t.text(), "héy\nx");
        t.handle(key(KeyCode::Backspace), true);
        t.handle(key(KeyCode::Backspace), true);
        t.handle(key(KeyCode::Left), true);
        t.handle(key(KeyCode::Backspace), true);
        assert_eq!(t.text(), "hy");
    }
}
