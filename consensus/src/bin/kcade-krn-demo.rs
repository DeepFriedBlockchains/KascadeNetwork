//! `kcade-krn-demo`: operate a KRN on a private, in-process KASCADE Simnet.
//!
//! TEST ONLY. No network, no ports, no keys, no value. See
//! `docs/development/KRN_OPERATOR_GUIDE_2026-12-11.md`.
//!
//! Usage:
//!   kcade-krn-demo [--profile quick|approved] [--config FILE] [walkthrough | COMMAND...]
//!   kcade-krn-demo --print-config quick|approved
//!
//! With no command it starts an interactive prompt (type `help`). Commands given on the command
//! line are separated by `;`, for example: `kcade-krn-demo "register alpha; run 80; status"`.

use kaspa_consensus::krn_demo::{DemoConfig, HELP, KrnDemo};
use std::io::{BufRead, Write};

fn profile(name: &str) -> Result<DemoConfig, String> {
    match name {
        "quick" => Ok(DemoConfig::quick()),
        "approved" => Ok(DemoConfig::approved()),
        other => Err(format!("unknown profile {other} (quick or approved)")),
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut config = DemoConfig::quick();
    let mut commands = vec![];
    while !args.is_empty() {
        let arg = args.remove(0);
        match arg.as_str() {
            "--profile" => {
                config = profile(&args.first().cloned().ok_or("--profile needs a name")?).inspect(|_| {
                    args.remove(0);
                })?
            }
            "--config" => {
                let path = if args.is_empty() { return Err("--config needs a file".into()) } else { args.remove(0) };
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                config = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
            }
            "--print-config" => {
                let name = if args.is_empty() { "quick".to_string() } else { args.remove(0) };
                println!("{}", serde_json::to_string_pretty(&profile(&name)?).unwrap());
                return Ok(());
            }
            "-h" | "--help" => {
                println!("kcade-krn-demo [--profile quick|approved] [--config FILE] [walkthrough | \"CMD; CMD\"]\n\n{HELP}");
                return Ok(());
            }
            _ => commands.extend(arg.split(';').map(|c| c.trim().to_string()).filter(|c| !c.is_empty())),
        }
    }
    config.validate()?;
    println!(
        "KASCADE KRN demo: private in-process Simnet, TEST ONLY. Profile: {} blocks/simulated hour, activation {} h, \
         uptime {} h, grace {} h, abandonment {} h, unbonding {} h.",
        config.blocks_per_hour,
        config.activation_hours,
        config.uptime_hours,
        config.grace_hours,
        config.abandonment_hours,
        config.unbonding_hours
    );
    let mut demo = KrnDemo::new(config)?;
    let mut failed = false;
    let mut execute = |demo: &mut KrnDemo, line: &str| -> bool {
        match demo.command(line) {
            None => false,
            Some(Ok(text)) => {
                print!("{text}");
                true
            }
            Some(Err(error)) => {
                println!("error: {error}");
                failed = true;
                true
            }
        }
    };
    if commands.is_empty() {
        println!("Type help for commands.");
        let stdin = std::io::stdin();
        loop {
            print!("krn> ");
            std::io::stdout().flush().ok();
            let mut line = String::new();
            if stdin.lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 || !execute(&mut demo, line.trim()) {
                break;
            }
        }
    } else {
        for command in &commands {
            println!("krn> {command}");
            if !execute(&mut demo, command) {
                break;
            }
        }
    }
    demo.shutdown();
    if failed { Err("one or more commands failed".into()) } else { Ok(()) }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
