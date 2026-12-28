use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::OnceLock;

use clap::Parser;

use hon::backup::InUse;
use hon::cli::{Cli, Command, man_page};
use hon::commands::{self, Ctx, track};
use hon::config::{Config, Paths};
use hon::tui::{self, Start};
use hon_core::db::Db;
use hon_core::plugins::store::Store;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: hon_core::alloc::Alloc = hon_core::alloc::Alloc;

fn main() -> ExitCode {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    hon_core::alloc::map_big_blocks();
    abort_on_panic();
    let cli = Cli::parse();
    #[cfg(target_os = "macos")]
    if matches!(cli.command, None | Some(Command::Read { .. })) {
        hon_core::alloc::space_efficient_malloc();
    }
    start(cli)
}

#[tokio::main]
async fn start(cli: Cli) -> ExitCode {
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        None => tui::run(context()?, Start::Search).await,
        Some(Command::Read {
            title,
            chapter,
            source,
            novel,
        }) => {
            let ctx = context_for(novel)?;
            commands::read(ctx, &title, chapter.as_deref(), source.as_deref()).await
        }
        Some(Command::Export {
            title,
            chapters,
            source,
            output,
        }) => {
            commands::export(
                &context_for(true)?,
                &title,
                chapters.as_ref(),
                source.as_deref(),
                output.as_deref(),
                &mut std::io::stdout(),
            )
            .await
        }
        Some(Command::Man) => {
            std::io::stdout().write_all(&man_page())?;
            Ok(())
        }
        Some(Command::Search { query }) => {
            commands::search(&context()?, &query, &mut std::io::stdout()).await
        }
        Some(Command::Download {
            title,
            chapters,
            source,
            novel,
            format,
        }) => {
            let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            commands::download(
                &context_for(novel)?,
                &title,
                &chapters,
                source.as_deref(),
                format,
                interactive,
            )
            .await
        }
        Some(Command::Login { tracker: _ }) => {
            let paths = Paths::detect()?;
            let open = |url: &str| {
                let _ = open::that_detached(url);
            };
            let endpoint = hon_core::track::anilist::ENDPOINT;
            track::login(
                &paths,
                endpoint,
                track::read_token,
                &mut std::io::stdout(),
                open,
            )
            .await
        }
        Some(Command::Logout { tracker: _ }) => {
            track::logout(&Paths::detect()?, &mut std::io::stdout())
        }
        Some(Command::Track {
            title,
            source,
            novel,
        }) => {
            let ctx = context_for(novel)?;
            let mut choose = track::terminal_chooser();
            let out = &mut std::io::stdout();
            let result = track::track(&ctx, &title, source.as_deref(), &mut choose, out).await;
            ctx.finish_tracking().await;
            result
        }
        Some(Command::Backup { file }) => {
            commands::backup::backup(&Paths::detect()?, file.as_deref(), &mut std::io::stdout())
        }
        Some(Command::Restore {
            file,
            replace,
            settings,
            yes,
        }) => {
            let options = commands::backup::Options {
                replace,
                settings,
                yes,
            };
            let out = &mut std::io::stdout();
            let ask = &mut commands::backup::ask_on_terminal;
            commands::backup::restore(&Paths::detect()?, &file, options, ask, out).await
        }
        Some(Command::Repo { command }) => {
            commands::plugins::repo(&Paths::detect()?, command, &mut std::io::stdout()).await
        }
        Some(Command::Source { command }) => {
            commands::plugins::source(&Paths::detect()?, command, &mut std::io::stdout()).await
        }
    }
}

/// A panic anywhere, a spawned task included, ends hon once the message is printed, as
/// `panic = "abort"` would. hon builds with unwinding because Luau's errors are C++
/// exceptions that unwind through Rust frames. The TUI's hook, installed later, restores the
/// terminal and then calls this one.
fn abort_on_panic() {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        print(info);
        std::process::abort();
    }));
}

/// [`context`], looking only at novels with `novel`.
fn context_for(novel: bool) -> anyhow::Result<Ctx> {
    let ctx = context()?;
    Ok(if novel { ctx.only_novels() } else { ctx })
}

/// Tells a restore in another hon that this one has the library open, until it exits.
static IN_USE: OnceLock<InUse> = OnceLock::new();

/// Must run inside the tokio runtime: installed plugins load here.
fn context() -> anyhow::Result<Ctx> {
    let paths = Paths::detect()?;
    IN_USE.get_or_init(|| InUse::mark_or_warn(&paths));
    let config = Config::load(&paths)?;
    let db = Db::open(&paths.db_file)?;
    let sources = commands::with_local(
        Store::new(&db, &paths.plugins_dir).load_installed()?,
        &config,
    );
    let tracking = track::Tracking::start(&paths).unwrap_or_else(|e| {
        eprintln!("warning: {e:#}");
        None
    });
    Ok(Ctx {
        sources,
        db,
        config,
        tracking,
    })
}
