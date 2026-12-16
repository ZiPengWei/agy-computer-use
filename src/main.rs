#![allow(unexpected_cfgs)]
#![recursion_limit = "256"]

mod cdp;
mod cli;
mod controller;
mod hud_client;
mod mcp;
mod policy;
mod refusal;
mod routine;
mod safety;
mod script_engine;
mod snapshot;
mod types;
mod updater;
mod vision_tools;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "windows")]
mod windows;

use hud_client::{DEFAULT_HUD_HOST, DEFAULT_HUD_PORT};

fn main() {
    #[cfg(target_os = "macos")]
    macos::ax::warm_keyboard_layout_on_main();

    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("mcp");

    let res = match mode {
        "mcp" => mcp::run_mcp_server(),
        "hud" => {
            let mut host = DEFAULT_HUD_HOST.to_string();
            let mut port = DEFAULT_HUD_PORT;
            let mut i = 2usize;
            while i < args.len() {
                if args[i] == "--host" && i + 1 < args.len() {
                    host = args[i + 1].clone();
                    i += 2;
                } else if args[i] == "--port" && i + 1 < args.len() {
                    if let Ok(p) = args[i + 1].parse::<u16>() {
                        port = p;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            #[cfg(target_os = "macos")]
            {
                macos::hud::run_hud_daemon(&host, port)
            }
            #[cfg(target_os = "windows")]
            {
                windows::hud::run_hud_daemon(&host, port)
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                Err("HUD daemon is only supported on macOS and Windows".to_string())
            }
        }
        "cli" => cli::run_cli(&args[2..]),
        "-V" | "--version" => {
            println!("computer-use {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "-h" | "--help" => {
            println!(
                "computer-use {} (Pure-Rust Native Desktop Automation & Canvas Engine)\n\n\
                 Usage:\n  \
                   computer-use [mcp]                         Start JSON-RPC 2.0 Stdio MCP server (default)\n  \
                   computer-use hud [--host H] [--port P]     Start native Z-ordered multi-app HUD daemon\n  \
                   computer-use cli <subcommand> [...]        Run CLI commands (permissions, windows, inspect, find-text, click-text, screenshot, stop-hud, check-update, update, verify)\n  \
                   computer-use --version                     Print version",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        other => Err(format!("Unknown mode: {other} (expected 'mcp', 'hud', or 'cli')")),
    };

    if let Err(err) = res {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}
