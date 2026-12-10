use std::io::{self, stdout};

use crossterm::{
    cursor::Show,
    event::{self, Event, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::ui;

trait TerminalControl {
    fn enable_raw_mode(&mut self) -> io::Result<()>;
    fn enter_alternate_screen(&mut self) -> io::Result<()>;
    fn show_cursor(&mut self) -> io::Result<()>;
    fn leave_alternate_screen(&mut self) -> io::Result<()>;
    fn disable_raw_mode(&mut self) -> io::Result<()>;
}

struct CrosstermControl;

impl TerminalControl for CrosstermControl {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        enable_raw_mode()
    }

    fn enter_alternate_screen(&mut self) -> io::Result<()> {
        execute!(stdout(), EnterAlternateScreen)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        execute!(stdout(), Show)
    }

    fn leave_alternate_screen(&mut self) -> io::Result<()> {
        execute!(stdout(), LeaveAlternateScreen)
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        disable_raw_mode()
    }
}

struct TerminalGuard<C: TerminalControl> {
    control: C,
    raw_mode: bool,
    alternate_screen: bool,
}

impl<C: TerminalControl> TerminalGuard<C> {
    fn enter(control: C) -> io::Result<Self> {
        let mut guard = Self {
            control,
            raw_mode: false,
            alternate_screen: false,
        };

        // An operation can fail after partially changing the terminal.
        guard.raw_mode = true;
        guard.control.enable_raw_mode()?;
        guard.alternate_screen = true;
        guard.control.enter_alternate_screen()?;
        Ok(guard)
    }

    fn restore(&mut self) -> io::Result<()> {
        let mut first_error = None;
        let mut record = |result: io::Result<()>| {
            if let Err(error) = result {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        };

        if std::mem::take(&mut self.alternate_screen) {
            record(self.control.show_cursor());
            record(self.control.leave_alternate_screen());
        }
        if std::mem::take(&mut self.raw_mode) {
            record(self.control.disable_raw_mode());
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl<C: TerminalControl> Drop for TerminalGuard<C> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub fn run() -> io::Result<()> {
    let mut guard = TerminalGuard::enter(CrosstermControl)?;
    let result = (|| {
        let backend = CrosstermBackend::new(stdout());
        let mut terminal = Terminal::new(backend)?;
        let mut app = ui::App::default();

        loop {
            app.tick();
            terminal.draw(|frame| ui::draw(frame, &app))?;
            if event::poll(std::time::Duration::from_millis(250))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind != KeyEventKind::Release && app.handle(key) {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();
    let cleanup = guard.restore();
    result.and(cleanup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, panic::AssertUnwindSafe, rc::Rc};

    struct FakeControl {
        calls: Rc<RefCell<Vec<&'static str>>>,
        fail_on: Option<&'static str>,
    }

    impl FakeControl {
        fn call(&self, name: &'static str) -> io::Result<()> {
            self.calls.borrow_mut().push(name);
            if self.fail_on == Some(name) {
                Err(io::Error::other(name))
            } else {
                Ok(())
            }
        }
    }

    impl TerminalControl for FakeControl {
        fn enable_raw_mode(&mut self) -> io::Result<()> {
            self.call("enable_raw")
        }

        fn enter_alternate_screen(&mut self) -> io::Result<()> {
            self.call("enter_screen")
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.call("show_cursor")
        }

        fn leave_alternate_screen(&mut self) -> io::Result<()> {
            self.call("leave_screen")
        }

        fn disable_raw_mode(&mut self) -> io::Result<()> {
            self.call("disable_raw")
        }
    }

    fn fake(fail_on: Option<&'static str>) -> (FakeControl, Rc<RefCell<Vec<&'static str>>>) {
        let calls = Rc::new(RefCell::new(Vec::new()));
        (FakeControl { calls: Rc::clone(&calls), fail_on }, calls)
    }

    #[test]
    fn restores_once_after_success() {
        let (control, calls) = fake(None);
        let mut guard = TerminalGuard::enter(control).unwrap();
        guard.restore().unwrap();
        drop(guard);
        assert_eq!(*calls.borrow(), ["enable_raw", "enter_screen", "show_cursor", "leave_screen", "disable_raw"]);
    }

    #[test]
    fn restores_after_partial_setup_failure() {
        for (failure, expected) in [
            ("enable_raw", vec!["enable_raw", "disable_raw"]),
            ("enter_screen", vec!["enable_raw", "enter_screen", "show_cursor", "leave_screen", "disable_raw"]),
        ] {
            let (control, calls) = fake(Some(failure));
            assert!(TerminalGuard::enter(control).is_err());
            assert_eq!(*calls.borrow(), expected);
        }
    }

    #[test]
    fn attempts_all_cleanup_steps_when_one_fails() {
        for failure in ["show_cursor", "leave_screen", "disable_raw"] {
            let (control, calls) = fake(Some(failure));
            let mut guard = TerminalGuard::enter(control).unwrap();
            assert_eq!(guard.restore().unwrap_err().to_string(), failure);
            drop(guard);
            assert_eq!(*calls.borrow(), ["enable_raw", "enter_screen", "show_cursor", "leave_screen", "disable_raw"]);
        }
    }

    #[test]
    fn restores_during_unwinding() {
        let (control, calls) = fake(None);
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _guard = TerminalGuard::enter(control).unwrap();
            panic!("application panic");
        }));
        assert!(result.is_err());
        assert_eq!(*calls.borrow(), ["enable_raw", "enter_screen", "show_cursor", "leave_screen", "disable_raw"]);
    }
}
