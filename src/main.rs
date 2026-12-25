//! F8nt binary entry point: config load, first-run Quick Start wizard,
//! terminal setup, ~30 FPS main loop, and clean teardown.

use std::io;
use std::time::Duration;

use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use f8nt::app::App;
use f8nt::config::Config;
use f8nt::quickstart::run_quickstart;
use f8nt::settings::{resolve_config_path, UserSettings};

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
}

fn main() -> anyhow::Result<()> {
    let (mut cfg, overrides) = Config::parse_with_overrides();

    if cfg.list_audio {
        println!("{}", f8nt::radio::list_audio_devices());
        return Ok(());
    }

    let config_path = resolve_config_path(cfg.config.as_deref());
    let mut config_unreadable = false;
    let existing = if config_path.exists() {
        match UserSettings::load(&config_path) {
            Ok(s) => {
                s.apply_to_config(&mut cfg, &overrides);
                Some(s)
            }
            Err(e) => {
                eprintln!(
                    "warning: failed to load {}: {e} (using defaults)",
                    config_path.display()
                );
                if let Ok(bad) = f8nt::fsutil::keep_bad_copy(&config_path) {
                    eprintln!("warning: kept a copy at {}", bad.display());
                }
                config_unreadable = true;
                None
            }
        }
    } else {
        None
    };

    let needs_first_run = !config_path.exists() && !cfg.no_setup && !overrides.has("call");
    let launch_wizard = cfg.setup || needs_first_run;

    let default_hook = std::panic::take_hook();
    let ui_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        if thread.id() == ui_thread {
            restore_terminal();
            default_hook(info);
        } else {
            // The app keeps running: report it in the event log, not over the screen.
            let name = thread.name().unwrap_or("background");
            f8nt::panics::record(format!("{name} thread: {info}").replace('\n', " "));
        }
    }));

    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;

    if launch_wizard {
        let initial = existing.unwrap_or_else(UserSettings::default);
        match run_quickstart(&mut terminal, initial, &config_path) {
            Ok(Some(saved)) => {
                saved.apply_to_config(&mut cfg, &overrides);
            }
            Ok(None) => {
                restore_terminal();
                let _ = terminal.show_cursor();
                return Ok(());
            }
            Err(e) => {
                restore_terminal();
                let _ = terminal.show_cursor();
                return Err(e.into());
            }
        }
    }

    cfg.config = Some(config_path);
    let mut app = App::new(cfg);
    // Don't replace a config we couldn't read with defaults on the way out.
    app.keep_config_on_exit = config_unreadable;
    app.adif_from_cli = overrides.has("adif");

    let result = run(&mut terminal, &mut app);

    restore_terminal();
    let _ = terminal.show_cursor();
    app.shutdown();
    result
}

fn run(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> anyhow::Result<()> {
    while !app.should_quit {
        app.tick();
        terminal.draw(|f| f8nt::ui::render(f, &app.snapshot()))?;
        if event::poll(Duration::from_millis(33))? {
            if let Event::Key(k) = event::read()? {
                app.handle_key(k);
            }
        }
    }
    Ok(())
}
