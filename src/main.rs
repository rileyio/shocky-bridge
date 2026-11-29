//! `shocky-bridge` — a PiShock <-> VRChat OSC bridge for the Shocky collar.
//!
//! M0: config, the OSC codec and the terminal shell. No sockets yet.

mod app;
mod config;
mod engine;
mod logfile;
mod osc;
mod params;
mod pishock;
mod selfcheck;
mod ui;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::layout::Rect;

use crate::app::{App, LinkState, PiShockState};
use crate::config::{Config, Transport};
use crate::osc::Link;

const HELP: &str = "\
shocky-bridge - PiShock <-> VRChat OSC bridge

USAGE:
    shocky-bridge [OPTIONS]

OPTIONS:
    -c, --config <FILE>      use this config file (default: platform config dir)
        --import-legacy <F>  import an existing ShockyVarPull.txt and exit
        --print-config       print the effective config as TOML and exit
        --check              validate the config and exit non-zero on errors
        --check-codec        run the in-process OSC codec check and exit
        --no-osc             run the UI without opening the OSC socket
        --transport <T>      override PiShock transport: broker | legacy
        --log-dir <DIR>      store the session log here (default: logs/ beside the config)
    -h, --help               show this help
    -V, --version            show the version
";

#[derive(Default)]
struct Args {
    config: Option<PathBuf>,
    import_legacy: Option<PathBuf>,
    print_config: bool,
    check: bool,
    check_codec: bool,
    no_osc: bool,
    transport: Option<String>,
    log_dir: Option<PathBuf>,
}

enum Action {
    Run(Args),
    Help,
    Version,
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<ExitCode> {
    match parse_args()? {
        Action::Help => {
            print!("{HELP}");
            Ok(ExitCode::SUCCESS)
        }
        Action::Version => {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Action::Run(args) => run(args),
    }
}

fn parse_args() -> Result<Action> {
    let mut args = Args::default();
    let mut argv = std::env::args().skip(1);

    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Action::Help),
            "-V" | "--version" => return Ok(Action::Version),
            "-c" | "--config" => {
                args.config = Some(PathBuf::from(
                    argv.next().context("--config needs a value")?,
                ));
            }
            "--import-legacy" => {
                args.import_legacy = Some(PathBuf::from(
                    argv.next().context("--import-legacy needs a value")?,
                ));
            }
            "--print-config" => args.print_config = true,
            "--check" => args.check = true,
            "--check-codec" => args.check_codec = true,
            "--no-osc" => args.no_osc = true,
            "--transport" => {
                args.transport = Some(argv.next().context("--transport needs a value")?);
            }
            "--log-dir" => {
                args.log_dir = Some(PathBuf::from(
                    argv.next().context("--log-dir needs a value")?,
                ));
            }
            other => bail!("unknown argument {other:?}; try --help"),
        }
    }

    Ok(Action::Run(args))
}

fn run(args: Args) -> Result<ExitCode> {
    // Resolved before `config` is moved out of `args`; nothing is created
    // until the log is actually opened below.
    let log_dir = resolve_log_dir(&args);

    let config_path = match args.config {
        Some(path) => path,
        None => Config::default_path()?,
    };

    // A codec check needs the prefix, but it must not create a config as a
    // side effect of a diagnostic.
    if args.check_codec {
        let config = if config_path.exists() {
            Config::load(&config_path)?
        } else {
            Config::default()
        };
        let report = selfcheck::codec_round_trip(&config.osc.prefix);
        let total = report.total();
        println!(
            "codec: {}/{} parameter packets round-trip",
            report.parameters, total
        );
        println!(
            "codec: {}/{} addresses map back to the contract",
            report.addresses, total
        );
        println!(
            "codec: {}/{} parameter names are in the table",
            report.table, total
        );
        println!(
            "codec: bundle {}",
            if report.bundle { "ok" } else { "FAILED" }
        );
        println!(
            "codec: argument coercion {}",
            if report.coercion { "ok" } else { "FAILED" }
        );
        for failure in &report.failures {
            println!("codec: {failure}");
        }
        return Ok(if report.passed() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    if let Some(legacy) = args.import_legacy {
        let text = std::fs::read_to_string(&legacy)
            .with_context(|| format!("could not read {}", legacy.display()))?;
        let config = Config::import_legacy(&text)?;
        config.save(&config_path)?;
        println!("imported {}", legacy.display());
        println!("wrote    {}", config_path.display());
        for problem in config.validate() {
            println!("  {:<5} {}", problem.label(), problem.message);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let (mut config, created) = Config::load_or_create(&config_path)?;

    if let Some(choice) = args.transport.as_deref() {
        config.pishock.transport = match choice {
            "broker" => Transport::BrokerV2,
            "legacy" => Transport::LegacyHttp,
            other => bail!("unknown --transport {other:?}; use broker or legacy"),
        };
    }

    if args.print_config {
        print!("{}", config.to_toml()?);
        return Ok(ExitCode::SUCCESS);
    }

    if args.check {
        println!("config: {}", config_path.display());
        let problems = config.validate();
        if problems.is_empty() {
            println!("ok");
        }
        for problem in &problems {
            println!("{:<5} {}", problem.label(), problem.message);
        }
        return Ok(if config.errors() > 0 {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        });
    }

    // Nothing to arm here: the power switch always starts off.
    if created {
        eprintln!(
            "created default config at {} — edit [account] or run --import-legacy",
            config_path.display()
        );
    }

    let link =
        if args.no_osc {
            LinkState::Disabled
        } else {
            let listen: SocketAddr = config.osc.listen.parse().with_context(|| {
                format!("osc.listen is not an address: {:?}", config.osc.listen)
            })?;
            let send_to: SocketAddr = config.osc.send_to.parse().with_context(|| {
                format!("osc.send_to is not an address: {:?}", config.osc.send_to)
            })?;
            match Link::spawn(listen, send_to) {
                Ok(link) => LinkState::Running(link),
                // Not fatal: the UI still shows the config and the log explains it.
                Err(err) => LinkState::Failed(format!("bind {listen}: {err}")),
            }
        };

    // The stored log is best-effort: without a directory the bridge still
    // runs, it just keeps no file. This happens before raw mode, so the note
    // is readable in scrollback.
    let log_file = match log_dir {
        Some(dir) => match logfile::LogFile::open(&dir) {
            Ok(file) => Some(file),
            Err(err) => {
                eprintln!("log file disabled: {} ({err})", dir.display());
                None
            }
        },
        None => None,
    };

    // The bridge always starts with the power switch off: no connection is
    // opened until the user turns it on.
    let app = match log_file {
        Some(file) => App::with_log_file(
            config,
            config_path,
            created,
            link,
            PiShockState::Standby,
            Some(file),
        ),
        None => App::new(config, config_path, created, link, PiShockState::Standby),
    };
    run_tui(app)
}

fn resolve_log_dir(args: &Args) -> Option<PathBuf> {
    if let Some(dir) = &args.log_dir {
        return Some(dir.clone());
    }
    match Config::log_dir() {
        Ok(dir) => Some(dir),
        Err(err) => {
            eprintln!("log file disabled: {err:#}");
            None
        }
    }
}

/// Button presses/releases and the wheel, in SGR coordinates. Deliberately
/// without any-motion tracking (`?1003`): we never need hover, and asking for
/// it makes terminals treat the whole pane as a pointer-grabbing surface.
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1000l";

/// OSC 22 (kitty, foot, and friends): ask for the ordinary arrow instead of the
/// text I-beam. Unsupported terminals ignore it.
const POINTER_DEFAULT: &str = "\x1b]22;default\x1b\\";
const POINTER_RESET: &str = "\x1b]22;\x1b\\";

fn write_control(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn run_tui(mut app: App) -> Result<ExitCode> {
    let mut terminal = ratatui::try_init().context("could not initialise the terminal")?;
    write_control(POINTER_DEFAULT);
    write_control(MOUSE_ON);
    let result = event_loop(&mut terminal, &mut app);
    app.shutdown();
    write_control(POINTER_RESET);
    write_control(MOUSE_OFF);
    ratatui::restore();
    result?;
    Ok(ExitCode::SUCCESS)
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        app.tick();
        terminal.draw(|frame| ui::draw(frame, app))?;

        if event::poll(app.poll_interval())? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
                Event::Mouse(mouse) => {
                    let size = terminal.size()?;
                    app.on_mouse(mouse, Rect::new(0, 0, size.width, size.height));
                }
                _ => {}
            }
        }

        if app.quit {
            return Ok(());
        }
    }
}
