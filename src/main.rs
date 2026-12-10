mod actions;
mod extract;
mod hints;
mod hyperlinks;
mod patterns;
mod rex;
mod screen;

use extract::{run_emit, run_extract, ExtractConfig, GrabScope};
use hints::{run_hints, HintMode, HintsConfig};
use patterns::FilterKind;
use rex::RexClient;
use std::env;
use std::path::PathBuf;
use std::process;

fn usage() {
    eprintln!(
        "rex-grapple {}\n\nUSAGE:\n  rex-grapple hints   --session S --block B [--client C] [--cwd DIR] [--viewer V] [--editor ED] [--zoomed]\n  rex-grapple leap    --session S --block B [--client C] [--cwd DIR] [--viewer V] [--editor ED] [--zoomed]\n  rex-grapple extract --session S --block B [--filter word|line|url|osc8|path|quote|s-quote|all] [--scope window|scrollback] [--viewer V] [--editor ED] [--zoomed]\n  rex-grapple emit    --state FILE [--next-filter] [--next-scope] [--prompt]\n  rex-grapple version",
        env!("CARGO_PKG_VERSION")
    );
}

fn flag_val(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        usage();
        process::exit(2);
    };

    let res = match cmd {
        "version" | "--version" | "-V" => {
            println!("rex-grapple {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "hints" | "leap" => {
            let Some(session) = flag_val(&args, "--session") else {
                eprintln!("missing --session");
                process::exit(2);
            };
            let Some(block) = flag_val(&args, "--block") else {
                eprintln!("missing --block");
                process::exit(2);
            };
            let rex = RexClient::new(session, block);
            let client = flag_val(&args, "--client")
                .or_else(|| env::var("REX_CLIENT").ok())
                .filter(|s| !s.is_empty());
            let cwd = flag_val(&args, "--cwd").or_else(|| rex.block_cwd(&rex.block));
            let viewer = flag_val(&args, "--viewer");
            let editor = flag_val(&args, "--editor").unwrap_or_default();
            let zoomed = has_flag(&args, "--zoomed");
            let mode = if cmd == "leap" {
                HintMode::Leap
            } else {
                HintMode::Viewport
            };
            run_hints(
                &rex,
                HintsConfig {
                    mode,
                    client,
                    cwd,
                    viewer,
                    editor,
                    zoomed,
                },
            )
        }
        "extract" => {
            let Some(session) = flag_val(&args, "--session") else {
                eprintln!("missing --session");
                process::exit(2);
            };
            let Some(block) = flag_val(&args, "--block") else {
                eprintln!("missing --block");
                process::exit(2);
            };
            let filter = flag_val(&args, "--filter")
                .map(|s| FilterKind::from_str_loose(&s))
                .unwrap_or(FilterKind::Word);
            let scope = flag_val(&args, "--scope")
                .map(|s| GrabScope::from_str_loose(&s))
                .unwrap_or(GrabScope::Window);
            let zoomed = has_flag(&args, "--zoomed");
            let rex = RexClient::new(session, block);
            run_extract(
                &rex,
                ExtractConfig {
                    filter,
                    scope,
                    zoomed,
                    viewer: flag_val(&args, "--viewer"),
                    editor: flag_val(&args, "--editor").unwrap_or_default(),
                },
            )
        }
        "emit" => {
            let Some(state) = flag_val(&args, "--state") else {
                eprintln!("missing --state");
                process::exit(2);
            };
            run_emit(
                &PathBuf::from(state),
                has_flag(&args, "--next-filter"),
                has_flag(&args, "--next-scope"),
                has_flag(&args, "--prompt"),
            )
        }
        _ => {
            usage();
            process::exit(2);
        }
    };

    if let Err(err) = res {
        let interactive = matches!(cmd, "hints" | "leap" | "extract");
        if interactive && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            eprintln!("rex-grapple: {err}\n\nPress any key to close…");
            let _ = crossterm::terminal::enable_raw_mode();
            let _ = crossterm::event::read();
            let _ = crossterm::terminal::disable_raw_mode();
            process::exit(0);
        }
        eprintln!("rex-grapple: {err}");
        process::exit(1);
    }
}
