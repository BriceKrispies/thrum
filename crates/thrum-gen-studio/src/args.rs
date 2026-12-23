//! Command-line options, parsed by hand.

use thrum_gen_core::OntogenError;

pub const DEFAULT_STATE_FILE: &str = ".ontogen-cache/studio-state.json";
pub const DEFAULT_EXIT_AFTER: u32 = 3;

pub const HELP: &str = "\
thrum-gen-studio: interactive creature studio

USAGE:
    thrum-gen-studio [OPTIONS]

OPTIONS:
    --species <name|path>    species to generate from (name, or path to a species .json)
    --seed <n>               genesis seed for --species
    --creature <file>        open a creature document
    --live <species.json>    open a live (hot-reloading) creature bound to a species file
    --events <file>          event file watched together with --live
    --shaders <dir>          watch a directory of WGSL shaders
    --width <px>             initial window width
    --height <px>            initial window height
    --state <file>           editor-state file (default: .ontogen-cache/studio-state.json)
    --screenshot <png>       capture the whole window to a PNG and exit with status 0
    --exit-after <frames>    frames to draw before --screenshot captures (default: 3)
    --supervise              run as a supervisor that relaunches the studio on restart requests
    --help                   print this text

Exit status 75 means restart requested (the Restart button or F5).";

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub species: Option<String>,
    pub seed: Option<u64>,
    pub creature: Option<String>,
    pub live: Option<String>,
    pub events: Option<String>,
    pub shaders: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub state: String,
    pub screenshot: Option<String>,
    pub exit_after: u32,
    pub supervise: bool,
    pub help: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            species: None,
            seed: None,
            creature: None,
            live: None,
            events: None,
            shaders: None,
            width: None,
            height: None,
            state: DEFAULT_STATE_FILE.to_string(),
            screenshot: None,
            exit_after: DEFAULT_EXIT_AFTER,
            supervise: false,
            help: false,
        }
    }
}

fn number<T: std::str::FromStr>(flag: &str, text: &str) -> Result<T, OntogenError> {
    text.trim()
        .parse::<T>()
        .map_err(|_| OntogenError::new("cli.invalid_value", format!("`{flag}` needs a non-negative whole number, got `{text}`")).subject(flag))
}

/// Parse the arguments after the program name. Both `--flag value` and `--flag=value` are accepted.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Options, OntogenError> {
    let mut opts = Options::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |flag: &str| -> Result<String, OntogenError> {
            match inline.clone().or_else(|| it.next()) {
                Some(v) => Ok(v),
                None => Err(OntogenError::new("cli.missing_value", format!("`{flag}` needs a value")).subject(flag)),
            }
        };
        match flag.as_str() {
            "--species" => opts.species = Some(value(&flag)?),
            "--seed" => opts.seed = Some(number(&flag, &value(&flag)?)?),
            "--creature" => opts.creature = Some(value(&flag)?),
            "--live" => opts.live = Some(value(&flag)?),
            "--events" => opts.events = Some(value(&flag)?),
            "--shaders" => opts.shaders = Some(value(&flag)?),
            "--width" => opts.width = Some(number(&flag, &value(&flag)?)?),
            "--height" => opts.height = Some(number(&flag, &value(&flag)?)?),
            "--state" => opts.state = value(&flag)?,
            "--screenshot" => opts.screenshot = Some(value(&flag)?),
            "--exit-after" => opts.exit_after = number(&flag, &value(&flag)?)?,
            "--supervise" => opts.supervise = true,
            "--help" | "-h" => opts.help = true,
            other => {
                return Err(OntogenError::new("cli.unknown_flag", format!("unknown option `{other}`"))
                    .subject(other)
                    .hint("run `thrum-gen-studio --help` for the options"))
            }
        }
    }
    Ok(opts)
}
