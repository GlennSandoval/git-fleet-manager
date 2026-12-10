mod config;
mod terminal;
mod ui;

fn main() -> std::io::Result<()> {
    terminal::run()
}
