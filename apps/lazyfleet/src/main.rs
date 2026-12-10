mod action_ui;
mod config;
mod details;
mod terminal;
mod ui;

fn main() -> std::io::Result<()> {
    terminal::run()
}
