use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pane {
    #[default]
    Fleets,
    Repository,
}

#[derive(Default)]
pub struct App {
    focused: Pane,
}

impl App {
    /// Handle a key and return whether the application should quit.
    pub fn handle(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return false;
        }

        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Tab | KeyCode::BackTab => {
                self.focused = match self.focused {
                    Pane::Fleets => Pane::Repository,
                    Pane::Repository => Pane::Fleets,
                };
            }
            _ => {}
        }
        false
    }
}

pub fn draw(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let show_header = area.height >= 6;
    let show_help = area.height >= 3;
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(u16::from(show_header)),
            Constraint::Min(0),
            Constraint::Length(u16::from(show_help)),
        ])
        .split(area);

    if show_header {
        frame.render_widget(
            Paragraph::new(" LAZYFLEET  /  fleet workspace")
                .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            sections[0],
        );
    }

    let panes = Layout::default()
        .direction(if area.width < 60 {
            Direction::Vertical
        } else {
            Direction::Horizontal
        })
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
        .split(sections[1]);

    let block = |title, pane| {
        let focused = app.focused == pane;
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(if focused {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            })
    };
    frame.render_widget(
        Paragraph::new("No fleets available.\nFleet discovery is not available yet.")
            .block(block(" Fleets ", Pane::Fleets))
            .wrap(Wrap { trim: false }),
        panes[0],
    );
    frame.render_widget(
        Paragraph::new("No repository selected.\nSelect a fleet to view its repositories.")
            .block(block(" Repository ", Pane::Repository))
            .wrap(Wrap { trim: false }),
        panes[1],
    );

    if show_help {
        let help = if area.width < 38 {
            "Tab switch  q quit"
        } else {
            match app.focused {
                Pane::Fleets => " Fleets  ·  Tab: repository  ·  q: quit",
                Pane::Repository => " Repository  ·  Tab: fleets  ·  q: quit",
            }
        };
        frame.render_widget(Paragraph::new(Line::from(help)), sections[2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventState, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn tab_switches_focus_and_q_quits() {
        let mut app = App::default();
        assert_eq!(app.focused, Pane::Fleets);
        assert!(!app.handle(key(KeyCode::Tab)));
        assert_eq!(app.focused, Pane::Repository);
        assert!(!app.handle(key(KeyCode::BackTab)));
        assert_eq!(app.focused, Pane::Fleets);
        assert!(!app.handle(key(KeyCode::Down)));
        assert!(app.handle(key(KeyCode::Char('q'))));
    }

    #[test]
    fn release_events_do_not_trigger_actions() {
        let mut app = App::default();
        let release = KeyEvent::new_with_kind_and_state(
            KeyCode::Char('q'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
            KeyEventState::NONE,
        );
        assert!(!app.handle(release));
        assert_eq!(app.focused, Pane::Fleets);
    }

    #[test]
    fn wide_layout_shows_empty_state_and_contextual_help() {
        let mut app = App::default();
        let text = screen(&app, 100, 12).join("\n");
        assert!(text.contains("No fleets available."));
        assert!(text.contains("Fleet discovery is not available yet."));
        assert!(text.contains("No repository selected."));
        assert!(text.contains("Tab: repository"));
        app.handle(key(KeyCode::Tab));
        assert!(screen(&app, 100, 12).join("\n").contains("Tab: fleets"));
    }

    #[test]
    fn narrow_layout_stacks_panes_and_keeps_navigation_visible() {
        let rows = screen(&App::default(), 25, 12);
        let fleets = rows.iter().position(|row| row.contains("Fleets")).unwrap();
        let repository = rows.iter().position(|row| row.contains("Repository")).unwrap();
        assert!(fleets < repository);
        assert!(rows.last().unwrap().contains("Tab switch  q quit"));
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        for (width, height) in [(1, 1), (2, 2), (10, 3)] {
            screen(&App::default(), width, height);
        }
    }
}
