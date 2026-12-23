//! `ontogen` — command-line front end.
//!
//! This binary contains no creature logic. Every subcommand is generated from
//! the command registry in `thrum-gen-runtime` and executed through the same
//! `execute` function the long-running service uses.
//!
//! Output contract: standard output carries JSON only — the command's
//! `result` object, or with `--json` the full response envelope
//! (`id`, `ok`, `command`, `result` | `error`, `meta`). Human-readable
//! diagnostics go to standard error; without `--json` a failed command also
//! prints its error as one line of JSON (`{"error": {...}}`) after the readable
//! line. Exit status: 0 success, 1 command failure, 2 usage error, 3 the
//! command succeeded but its result reports a failed check (`valid`, `passed`
//! or `verified` is false).

use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::{Map, Value};
use std::io::Write;
use thrum_gen_runtime::commands::{CommandSpec, Ty};
use thrum_gen_runtime::{execute, registry, CommandRequest, Session};

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn arg_for(p: &thrum_gen_runtime::commands::ParamSpec) -> Arg {
    let long = leak(p.name.replace('_', "-"));
    let mut help = p.help.to_string();
    if let Ty::Enum(values) = p.ty {
        help.push_str(&format!(" [{}]", values.join(", ")));
    }
    if let Some(d) = p.default {
        help.push_str(&format!(" (default: {d})"));
    }
    // Only numeric values may start with `-` (`--yaw -30`); for anything else a leading `-` is a usage error.
    let numeric = matches!(p.ty, Ty::F64 | Ty::U64 | Ty::Numbers);
    let mut arg = Arg::new(p.name).long(long).help(help).required(p.required).allow_hyphen_values(numeric);
    arg = match p.ty {
        // `--flag` means true; `--flag false` is also accepted.
        Ty::Bool => arg.num_args(0..=1).default_missing_value("true").value_name("BOOL").value_parser(["true", "false", "yes", "no", "1", "0"]),
        Ty::U64 => arg.value_name("N"),
        Ty::F64 => arg.value_name("NUMBER"),
        Ty::Path => arg.value_name("PATH"),
        Ty::Json => arg.value_name("JSON"),
        Ty::List => arg.value_name("A,B,... | [JSON array]"),
        Ty::Numbers => arg.value_name("X,Y,... | [JSON array]"),
        Ty::Str | Ty::Enum(_) => arg.value_name("VALUE"),
    };
    arg.action(ArgAction::Set)
}

fn subcommand_for(spec: &CommandSpec, leaf: &'static str) -> Command {
    let mut c = Command::new(leaf).about(spec.summary).after_help(leak(format!("Result: {}", spec.returns)));
    for p in &spec.params {
        c = c.arg(arg_for(p));
    }
    c
}

fn build_cli(specs: &[CommandSpec]) -> Command {
    let mut root = Command::new("ontogen")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Deterministic creature synthesis and development engine")
        .long_about(
            "Creature = Generate(SpeciesDefinition, Seed, OrderedEvents, GeneratorVersion).\n\
             Standard output is always JSON. `ontogen schema` describes every command; \
             `ontogen serve --transport stdio` runs the same commands as a long-lived NDJSON service.",
        )
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print the full response envelope (id, ok, command, result|error, meta) instead of only the result"),
        )
        .arg(Arg::new("compact").long("compact").global(true).action(ArgAction::SetTrue).help("Print JSON on a single line"));

    // Group dotted names: `event.apply` becomes `ontogen event apply`, `deform.revise.preview`
    // becomes `ontogen deform revise preview` (one nesting level per dot).
    let mut heads: Vec<&'static str> = Vec::new();
    for spec in specs {
        let head = spec.name.split('.').next().unwrap_or(spec.name);
        if !heads.contains(&head) {
            heads.push(leak(head.to_string()));
        }
    }
    for head in heads {
        let cmd = nested_command(specs, head);
        root = root.subcommand(cmd);
    }
    root.subcommand(
        Command::new("serve")
            .about("Run the long-lived command service: newline-delimited JSON requests in, correlated JSON responses out")
            .arg(Arg::new("transport").long("transport").default_value("stdio").value_parser(["stdio"]).help("Transport (stdio)"))
            .arg(Arg::new("species-dir").long("species-dir").value_name("PATH").help("Extra directory searched for species definitions")),
    )
}

/// The subcommand for dotted prefix `path`: the command of that exact name (if any) plus a nested
/// subcommand for every distinct next segment below it.
fn nested_command(specs: &[CommandSpec], path: &'static str) -> Command {
    let prefix = format!("{path}.");
    let leaf_name = path.rsplit('.').next().unwrap_or(path);
    let own = specs.iter().find(|s| s.name == path);
    let mut nexts: Vec<&str> = Vec::new();
    for s in specs {
        if let Some(rest) = s.name.strip_prefix(&prefix) {
            let seg = rest.split('.').next().unwrap_or(rest);
            if !nexts.contains(&seg) {
                nexts.push(seg);
            }
        }
    }
    let mut cmd = match own {
        Some(spec) => subcommand_for(spec, leaf_name),
        None => Command::new(leaf_name).about(leak(format!("{path} commands"))).subcommand_required(true).arg_required_else_help(true),
    };
    for seg in nexts {
        cmd = cmd.subcommand(nested_command(specs, leak(format!("{path}.{seg}"))));
    }
    if own.is_some() && specs.iter().any(|s| s.name.starts_with(&prefix)) {
        cmd = cmd.args_conflicts_with_subcommands(true);
    }
    cmd
}

fn collect_params(spec: &CommandSpec, m: &ArgMatches) -> Map<String, Value> {
    let mut params = Map::new();
    for p in &spec.params {
        if let Some(v) = m.get_one::<String>(p.name) {
            params.insert(p.name.to_string(), Value::String(v.clone()));
        }
    }
    params
}

fn print_json(value: &Value, compact: bool) {
    let text = if compact { serde_json::to_string(value) } else { serde_json::to_string_pretty(value) }.unwrap_or_else(|_| "null".into());
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{text}");
    let _ = lock.flush();
}

fn main() {
    thrum_gen_core::trace::start();
    let specs = registry();
    let matches = build_cli(&specs).get_matches();
    let json_envelope = matches.get_flag("json");
    let compact = matches.get_flag("compact");

    let (head, sub) = match matches.subcommand() {
        Some(pair) => pair,
        None => std::process::exit(2),
    };

    if head == "serve" {
        let mut session = Session::new("service");
        if let Some(dir) = sub.get_one::<String>("species-dir") {
            session.species_dirs.insert(0, dir.into());
        }
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        match thrum_gen_runtime::serve(&mut session, stdin.lock(), stdout.lock()) {
            Ok(_) => std::process::exit(0),
            Err(e) => {
                eprintln!("ontogen serve: I/O error: {e}");
                std::process::exit(1);
            }
        }
    }

    // Walk the nested subcommands back to the dotted command name.
    let mut name = head.to_string();
    let mut args = sub;
    while let Some((leaf, leaf_matches)) = args.subcommand() {
        name = format!("{name}.{leaf}");
        args = leaf_matches;
    }
    let spec = match specs.iter().find(|s| s.name == name).or_else(|| specs.iter().find(|s| s.name.replace('_', ".") == name)) {
        Some(s) => s,
        None => {
            eprintln!("ontogen: unknown command `{name}`");
            std::process::exit(2);
        }
    };

    let mut session = Session::new("cli");
    let response = execute(&mut session, CommandRequest { id: Value::Null, command: spec.name.to_string(), params: collect_params(spec, args) });
    if let Some(table) = thrum_gen_core::trace::report() {
        eprintln!("{table}");
    }
    let ok = response.ok;
    let check_failed = response.meta.check_failed;
    if json_envelope {
        print_json(&serde_json::to_value(&response).unwrap_or(Value::Null), compact);
    } else if let Some(result) = &response.result {
        print_json(result, compact);
    }
    if let Some(err) = &response.error {
        eprintln!("ontogen {}: error {err}", spec.name.replace('.', " "));
        for d in &err.diagnostics {
            eprintln!(
                "  {:?} [{}] {}{}",
                d.severity,
                d.code,
                d.message,
                if d.subjects.is_empty() { String::new() } else { format!(" ({})", d.subjects.join(", ")) }
            );
        }
        if !json_envelope {
            eprintln!("{}", serde_json::json!({ "error": err }));
        }
    }
    std::process::exit(if !ok {
        1
    } else if check_failed {
        3
    } else {
        0
    });
}
