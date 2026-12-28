use std::{
    env,
    ffi::OsStr,
    ffi::OsString,
    fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use clap::{ArgAction, CommandFactory, FromArgMatches, Parser, ValueEnum};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use clap_complete::env::{Bash, Elvish, EnvCompleter, Fish, Powershell, Zsh};
use miette::{Report, miette};
use shadow_rs::shadow;
use terminal_size::{Height, Width, terminal_size};

mod browser;
mod pager;
mod resume;
mod shell_integration;
mod terminal_image;
mod terminal_image_probe;
mod ui_theme;

shadow!(build);

fn main() -> ExitCode {
    if let Some(exit_code) = complete_env() {
        return exit_code;
    }

    match try_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if let Some(clap_error) = error.downcast_ref::<clap::Error>() {
                clap_error
                    .print()
                    .expect("failed to print clap parsing error");
                return ExitCode::from(clap_error.exit_code() as u8);
            }

            eprintln!("{}", format_cli_error(&error));
            ExitCode::FAILURE
        }
    }
}

fn complete_env() -> Option<ExitCode> {
    let shell_name = std::env::var_os("COMPLETE")?;
    if shell_name.is_empty() || shell_name == "0" {
        return None;
    }

    let shell = match env_completer(std::path::Path::new(&shell_name)) {
        Ok(shell) => shell,
        Err(error) => {
            error.print().expect("failed to print completion error");
            return Some(ExitCode::from(error.exit_code() as u8));
        }
    };

    // SAFETY: mirrors clap_complete's initialization behavior and runs before app logic.
    unsafe {
        std::env::remove_var("COMPLETE");
    }

    let mut argv = std::env::args_os().collect::<Vec<_>>();
    let completer = argv.remove(0);
    let escape_index = argv
        .iter()
        .position(|arg| *arg == "--")
        .map(|index| index + 1)
        .unwrap_or(argv.len());
    argv.drain(0..escape_index);

    let current_dir = std::env::current_dir().ok();
    let mut buf = Vec::new();
    if argv.is_empty() {
        let completer = completer.to_string_lossy().into_owned();
        write_completion_registration(shell.as_ref(), &completer, &mut buf)
            .expect("failed to write completion registration");
    } else {
        let mut cmd = completion_command_for(&argv);
        cmd.build();
        shell
            .write_complete(&mut cmd, argv, current_dir.as_deref(), &mut buf)
            .expect("failed to write dynamic completions");
    }
    std::io::stdout()
        .write_all(&buf)
        .expect("failed to write completion output");

    Some(ExitCode::SUCCESS)
}

fn env_completer(name: &std::path::Path) -> clap::error::Result<Box<dyn EnvCompleter>> {
    let name = name
        .file_stem()
        .unwrap_or(name.as_os_str())
        .to_string_lossy();
    let shell: Box<dyn EnvCompleter> = if Bash.is(&name) {
        Box::new(Bash)
    } else if Elvish.is(&name) {
        Box::new(Elvish)
    } else if Fish.is(&name) {
        Box::new(Fish)
    } else if Powershell.is(&name) {
        Box::new(Powershell)
    } else if Zsh.is(&name) {
        Box::new(Zsh)
    } else {
        return Err(clap::Error::raw(
            clap::error::ErrorKind::InvalidValue,
            format!("unsupported completion shell `{name}`"),
        ));
    };
    Ok(shell)
}

fn try_main() -> Result<()> {
    let options = parse_cli_args(env::args_os().skip(1))?;
    if options.rex_config {
        return write_output_direct(&resume::rex_config(&env::current_exe()?)?);
    }
    if let Some(shell) = options.install_completion {
        print!("{}", install_completion(shell)?);
        return Ok(());
    }
    if let Some(shell) = options.install_shell_integration {
        print!("{}", shell_integration::install(shell)?);
        return Ok(());
    }

    if let Some(directory) = browser_directory(&options, io::stdin().is_terminal())? {
        return browser::run(&directory, &options);
    }

    let total_started_at = Instant::now();
    let mut built_output = build_output(&options)?;
    let write_started_at = Instant::now();
    write_output(&mut built_output, &options)?;

    if let Some(timings) = built_output.timings.as_mut() {
        timings.write_output += write_started_at.elapsed();
        timings.total = total_started_at.elapsed();
        eprintln!("{}", timings.format());
    }

    Ok(())
}

fn browser_directory(options: &CliOptions, stdin_is_terminal: bool) -> Result<Option<PathBuf>> {
    if options.stdin || options.mode != OutputMode::Render {
        return Ok(None);
    }
    if options.paths.is_empty() && stdin_is_terminal {
        return Ok(Some(PathBuf::from(".")));
    }
    if options.paths.iter().any(|path| path.is_dir()) {
        if options.paths.len() != 1 {
            bail!("directory browsing takes a single directory; open files separately");
        }
        return Ok(Some(options.paths[0].clone()));
    }
    Ok(None)
}

#[derive(Debug)]
enum ReadSourceErrorKind {
    Directory,
    Io(io::Error),
}

#[derive(Debug)]
struct ReadSourceError {
    path: PathBuf,
    kind: ReadSourceErrorKind,
}

impl ReadSourceError {
    fn directory(path: PathBuf) -> Self {
        Self {
            path,
            kind: ReadSourceErrorKind::Directory,
        }
    }

    fn io(path: PathBuf, error: io::Error) -> Self {
        Self {
            path,
            kind: ReadSourceErrorKind::Io(error),
        }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn io_error(&self) -> Option<&io::Error> {
        match &self.kind {
            ReadSourceErrorKind::Directory => None,
            ReadSourceErrorKind::Io(error) => Some(error),
        }
    }
}

impl std::fmt::Display for ReadSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ReadSourceErrorKind::Directory => write!(
                f,
                "failed to read {}: path is a directory; pass a file path instead",
                self.path.display()
            ),
            ReadSourceErrorKind::Io(_) => write!(f, "failed to read {}", self.path.display()),
        }
    }
}

impl std::error::Error for ReadSourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.io_error()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

fn format_cli_error(error: &anyhow::Error) -> String {
    if let Some(read_error) = error.downcast_ref::<ReadSourceError>() {
        if let Some(io_error) = read_error.io_error() {
            let report = miette!("'{}': {}", read_error.path().display(), io_error);
            return format!("{report:?}");
        }

        let report = miette!(
            help = "pass a file path instead",
            "'{}' is a directory",
            read_error.path().display()
        );
        return format!("{report:?}");
    }

    format!("{:?}", Report::msg(error.to_string()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OutputMode {
    Render,
    DebugAst,
    DebugAnalysis,
    DebugSemantics,
    DebugVisual,
    DebugLayout,
    DebugRenderOps,
    DebugTerminal,
    DebugImage,
    Version,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum HyperlinkMode {
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
enum IconMode {
    #[default]
    Always,
    Never,
}

#[derive(Debug, Eq, PartialEq)]
struct CliOptions {
    rex_config: bool,
    no_resume: bool,
    line: Option<std::num::NonZeroUsize>,
    mode: OutputMode,
    debug_timing: bool,
    image_width: Option<usize>,
    image_height: Option<usize>,
    image_fit: ImageFitArg,
    image_background: ImageBackgroundArg,
    hyperlinks: HyperlinkMode,
    icons: IconMode,
    language: Option<String>,
    install_completion: Option<CompletionShell>,
    install_shell_integration: Option<CompletionShell>,
    cwd_file: Option<PathBuf>,
    stdin: bool,
    paths: Vec<PathBuf>,
}

#[derive(Debug, Default)]
struct DebugTimingStats {
    files: usize,
    input_bytes: usize,
    output_bytes: usize,
    read_source: Duration,
    render_pipeline: kat::RenderTimings,
    write_output: Duration,
    total: Duration,
}

impl DebugTimingStats {
    fn format(&self) -> String {
        format!(
            concat!(
                "kat timing",
                " files={}",
                " input_bytes={}",
                " output_bytes={}",
                " read={}",
                " detect={}",
                " highlight={}",
                " analysis_parse={}",
                " semantic={}",
                " injections={}",
                " nested_overlays={}",
                " layout={}",
                " ansi_render={}",
                " pipeline={}",
                " write={}",
                " total={}"
            ),
            self.files,
            self.input_bytes,
            self.output_bytes,
            format_duration(self.read_source),
            format_duration(self.render_pipeline.detect_document_kind),
            format_duration(self.render_pipeline.highlight),
            format_duration(self.render_pipeline.analysis_parse),
            format_duration(self.render_pipeline.semantic_overlays),
            format_duration(self.render_pipeline.injection_regions),
            format_duration(self.render_pipeline.nested_region_overlays),
            format_duration(self.render_pipeline.layout),
            format_duration(self.render_pipeline.render_styled_spans),
            format_duration(self.render_pipeline.total_render_pipeline()),
            format_duration(self.write_output),
            format_duration(self.total),
        )
    }
}

#[derive(Debug)]
struct BuiltOutput {
    output: String,
    timings: Option<DebugTimingStats>,
    contains_terminal_image: bool,
    viewer_document: Option<ViewerDocument>,
}

#[derive(Debug)]
struct ViewerDocument {
    segments: Vec<ViewerSegment>,
}

impl ViewerDocument {
    fn resume_target(&self, position: pager::Position) -> Option<(&Path, usize)> {
        let (file, line) = match self.segments.get(position.segment)? {
            // Each plain heading belongs to the following document.
            ViewerSegment::Plain(_) => (self.segments.get(position.segment + 1)?, 1),
            file => (file, position.line),
        };
        match file {
            ViewerSegment::Prepared {
                path: Some(path), ..
            } => Some((path, line)),
            _ => None,
        }
    }

    fn chrome(&self, exit: pager::ViewerExit) -> pager::ViewerChrome {
        let paths = self
            .segments
            .iter()
            .filter_map(|segment| match segment {
                ViewerSegment::Prepared {
                    path: Some(path), ..
                } => Some(ui_theme::display_path(path)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mode = self
            .segments
            .iter()
            .find_map(|segment| match segment {
                ViewerSegment::Prepared { render_options, .. } => Some(render_options.color_mode()),
                _ => None,
            })
            .unwrap_or(kat::ColorMode::NoColor);
        pager::ViewerChrome {
            title: if paths.is_empty() {
                "stdin".to_owned()
            } else {
                paths.join("  ")
            },
            theme: ui_theme::UiTheme::new(mode),
            exit,
        }
    }

    fn render(&self, terminal_width: usize) -> pager::PagerSource {
        let mut builder = pager::PagerSourceBuilder::default();
        for (source_id, segment) in self.segments.iter().enumerate() {
            match segment {
                ViewerSegment::Plain(output) => {
                    builder.append_plain(source_id, output, terminal_width)
                }
                ViewerSegment::Prepared {
                    document: prepared, ..
                } => {
                    builder.append(source_id, prepared, terminal_width);
                }
            }
        }
        builder.finish()
    }

    fn reload(&mut self, options: &CliOptions) -> Result<bool> {
        // Prepare every replacement before updating the visible document.
        let replacements = self
            .segments
            .iter()
            .map(|segment| {
                let ViewerSegment::Prepared {
                    path: Some(path),
                    fingerprint,
                    render_options,
                    ..
                } = segment
                else {
                    return Ok(None);
                };
                let bytes = read_bytes_from_path(path)?;
                let new_fingerprint = content_fingerprint(&bytes);
                if new_fingerprint == *fingerprint {
                    return Ok(None);
                }
                if should_render_path_as_image(options, path, &bytes) {
                    bail!("{} is now an image; reopen it to view", path.display());
                }
                let source = String::from_utf8_lossy(&bytes);
                let document = match options.language.as_deref() {
                    Some(language) => {
                        kat::PreparedDocument::named_language(language, &source, *render_options)?
                    }
                    None => kat::PreparedDocument::detect(Some(path), &source, *render_options)?,
                };
                Ok(Some((document, new_fingerprint)))
            })
            .collect::<Result<Vec<_>>>()?;
        let changed = replacements.iter().any(Option::is_some);
        for (segment, replacement) in self.segments.iter_mut().zip(replacements) {
            if let (
                ViewerSegment::Prepared {
                    document,
                    fingerprint,
                    ..
                },
                Some((replacement, new_fingerprint)),
            ) = (segment, replacement)
            {
                **document = replacement;
                *fingerprint = new_fingerprint;
            }
        }
        Ok(changed)
    }
}

#[derive(Debug)]
enum ViewerSegment {
    Plain(String),
    Prepared {
        path: Option<PathBuf>,
        document: Box<kat::PreparedDocument>,
        render_options: kat::RenderOptions,
        fingerprint: (u64, usize),
    },
}

struct RenderedSource {
    output: String,
    viewer_segment: Option<ViewerSegment>,
}

fn content_fingerprint(bytes: &[u8]) -> (u64, usize) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    (hasher.finish(), bytes.len())
}

fn format_duration(duration: Duration) -> String {
    format!("{:.3}ms", duration.as_secs_f64() * 1_000.0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum ImageFitArg {
    Contain,
    Original,
}

impl From<ImageFitArg> for terminal_image::ImageFit {
    fn from(value: ImageFitArg) -> Self {
        match value {
            ImageFitArg::Contain => Self::Contain,
            ImageFitArg::Original => Self::Original,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum ImageBackgroundArg {
    Terminal,
    Black,
    White,
    Checker,
}

impl From<ImageBackgroundArg> for terminal_image::ImageBackground {
    fn from(value: ImageBackgroundArg) -> Self {
        match value {
            ImageBackgroundArg::Terminal => Self::Terminal,
            ImageBackgroundArg::Black => Self::Black,
            ImageBackgroundArg::White => Self::White,
            ImageBackgroundArg::Checker => Self::Checker,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum CompletionShell {
    Bash,
    Fish,
    Zsh,
}

impl CompletionShell {
    fn env_completer(self) -> &'static dyn EnvCompleter {
        match self {
            Self::Bash => &Bash,
            Self::Fish => &Fish,
            Self::Zsh => &Zsh,
        }
    }

    fn script_file_name(self) -> &'static str {
        match self {
            Self::Bash => "kat",
            Self::Fish => "kat.fish",
            Self::Zsh => "_kat",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Zsh => "zsh",
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "kat",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true
)]
struct CliArgs {
    /// Print Rex resume rules for this executable and all local paths
    #[arg(long, group = "mode", conflicts_with_all = ["paths", "stdin", "no_resume", "debug_timing", "language", "hyperlinks", "icons", "image_width", "image_height", "image_fit", "image_background"])]
    rex_config: bool,
    #[arg(long, help = "Disable OSC 7577 program resume reports")]
    no_resume: bool,
    #[arg(long, value_name="N", conflicts_with_all=["mode","stdin"], help="Start the viewer at source line N (1-based)")]
    line: Option<std::num::NonZeroUsize>,
    #[arg(long = "debug-ast", group = "mode")]
    debug_ast: bool,
    #[arg(long = "debug-analysis", group = "mode")]
    debug_analysis: bool,
    #[arg(long = "debug-semantics", group = "mode")]
    debug_semantics: bool,
    #[arg(long = "debug-shell-semantics", group = "mode")]
    debug_shell_semantics: bool,
    #[arg(long = "debug-visual", group = "mode")]
    debug_visual: bool,
    #[arg(long = "debug-layout", group = "mode")]
    debug_layout: bool,
    #[arg(long = "debug-render-ops", group = "mode")]
    debug_render_ops: bool,
    #[arg(long = "debug-terminal", group = "mode")]
    debug_terminal: bool,
    #[arg(long = "debug-image", group = "mode")]
    debug_image: bool,
    #[arg(long = "debug-timing")]
    debug_timing: bool,
    #[arg(long = "image-width", value_name = "COLUMNS")]
    image_width: Option<usize>,
    #[arg(long = "image-height", value_name = "ROWS")]
    image_height: Option<usize>,
    #[arg(long = "image-fit", value_enum, default_value_t = ImageFitArg::Contain)]
    image_fit: ImageFitArg,
    #[arg(long = "image-background", value_enum, default_value_t = ImageBackgroundArg::Terminal)]
    image_background: ImageBackgroundArg,
    #[arg(long = "help", short = 'h', action = ArgAction::Help)]
    help: Option<bool>,
    #[arg(long = "version", short = 'V', group = "mode")]
    version: bool,
    #[arg(
        long = "install-completion",
        value_enum,
        group = "mode",
        value_name = "SHELL"
    )]
    install_completion: Option<CompletionShell>,
    #[arg(
        long,
        value_enum,
        group = "mode",
        value_name = "SHELL",
        help = "Install the shell wrapper for changing directory with o"
    )]
    install_shell_integration: Option<CompletionShell>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Write the chosen directory for the shell wrapper"
    )]
    cwd_file: Option<PathBuf>,
    #[arg(long)]
    language: Option<String>,
    #[arg(long, value_enum)]
    hyperlinks: Option<HyperlinkMode>,
    #[arg(long, value_enum, default_value_t = IconMode::Always, help = "Show Nerd Font icons in directory lists")]
    icons: IconMode,
    #[arg(
        long,
        conflicts_with_all = ["paths", "install_completion", "install_shell_integration"],
        help = "Read standard input instead of browsing the current directory"
    )]
    stdin: bool,
    #[arg(
        value_name = "PATH",
        help = "File or directory; defaults to the current directory in a terminal, or stdin in a pipe",
        add = ArgValueCompleter::new(complete_input_paths)
    )]
    paths: Vec<PathBuf>,
}

fn cli_command() -> clap::Command {
    CliArgs::command()
}

fn completion_command() -> clap::Command {
    completion_command_for(&[])
}

fn write_completion_registration(
    shell: &dyn EnvCompleter,
    completer: &str,
    buf: &mut dyn Write,
) -> io::Result<()> {
    let cmd = completion_command();
    let name = cmd.get_name().to_owned();
    let bin = cmd.get_bin_name().unwrap_or(&name).to_owned();
    shell.write_registration("COMPLETE", &name, &bin, completer, buf)
}

fn completion_command_for(args: &[OsString]) -> clap::Command {
    let mut command = cli_command();
    for arg_id in [
        "debug_ast",
        "debug_analysis",
        "debug_semantics",
        "debug_shell_semantics",
        "debug_visual",
        "debug_render_ops",
        "debug_terminal",
        "debug_image",
        "debug_timing",
        "image_width",
        "image_height",
        "image_fit",
        "image_background",
    ] {
        command = command.mut_arg(arg_id, |arg| arg.hide(true));
    }

    let current_token = args.last().and_then(|arg| arg.to_str()).unwrap_or_default();
    if current_token.starts_with('-') {
        command = command.mut_arg("paths", |arg| arg.hide(true));
    } else {
        for arg_id in [
            "help",
            "version",
            "stdin",
            "rex_config",
            "no_resume",
            "line",
            "language",
            "image_width",
            "image_height",
            "image_fit",
            "image_background",
        ] {
            command = command.mut_arg(arg_id, |arg| arg.hide(true));
        }
    }

    command
}

fn complete_input_paths(current: &OsStr) -> Vec<CompletionCandidate> {
    let Some((display_prefix, search_root, fragment)) = resolve_completion_root(current) else {
        return Vec::new();
    };

    let fragment = fragment.to_string_lossy();
    let mut prefix_matches = Vec::new();
    let mut substring_matches = Vec::new();
    for entry in fs::read_dir(search_root)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
    {
        let file_name = entry.file_name();
        let file_name_text = file_name.to_string_lossy();

        let mut suggestion = display_prefix.join(&file_name);
        let is_dir = entry.path().is_dir();
        if is_dir {
            suggestion.push("");
        } else if !entry.path().is_file() {
            continue;
        }

        let candidate =
            CompletionCandidate::new(suggestion.into_os_string()).hide(is_hidden_path(&file_name));
        if case_insensitive_starts_with(&file_name_text, &fragment) {
            prefix_matches.push((completion_kind_rank(is_dir), candidate));
            continue;
        }

        if should_include_substring_match(&file_name_text, &fragment) {
            substring_matches.push((completion_kind_rank(is_dir), candidate));
        }
    }

    prefix_matches.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    substring_matches
        .sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));

    let mut candidates = prefix_matches
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect::<Vec<_>>();
    candidates.extend(
        substring_matches
            .into_iter()
            .map(|(_, candidate)| candidate),
    );
    candidates
}

fn case_insensitive_starts_with(candidate: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }

    let candidate = candidate.to_lowercase();
    let prefix = prefix.to_lowercase();
    candidate.starts_with(&prefix)
}

fn should_include_substring_match(candidate: &str, fragment: &str) -> bool {
    if fragment.is_empty() || fragment.starts_with('.') {
        return false;
    }

    let candidate = candidate.to_lowercase();
    let fragment = fragment.to_lowercase();
    candidate.contains(&fragment)
}

fn completion_kind_rank(is_dir: bool) -> u8 {
    if is_dir { 1 } else { 0 }
}

fn resolve_completion_root(current: &OsStr) -> Option<(PathBuf, PathBuf, OsString)> {
    let (prefix, fragment) = split_completion_path(current);

    if prefix.is_absolute() {
        return Some((
            prefix.to_path_buf(),
            prefix.to_path_buf(),
            fragment.to_os_string(),
        ));
    }

    if prefix.iter().next() == Some(OsStr::new("~")) {
        let home = env::var_os("HOME").map(PathBuf::from)?;
        let home_relative = prefix.strip_prefix("~").ok()?;
        return Some((
            prefix.to_path_buf(),
            home.join(home_relative),
            fragment.to_os_string(),
        ));
    }

    let current_dir = env::current_dir().ok()?;
    Some((prefix.clone(), current_dir.join(&prefix), fragment))
}

fn split_completion_path(path: &OsStr) -> (PathBuf, OsString) {
    let path = path.to_string_lossy();
    if path.is_empty() {
        return (PathBuf::new(), OsString::new());
    }

    let separator = std::path::MAIN_SEPARATOR;
    if path == "." || path.ends_with(&format!("{separator}.")) {
        let prefix = if path == "." {
            PathBuf::new()
        } else {
            PathBuf::from(&path[..path.len() - 2])
        };
        return (prefix, OsString::from("."));
    }

    if path == ".." || path.ends_with(&format!("{separator}..")) {
        let prefix = if path == ".." {
            PathBuf::new()
        } else {
            PathBuf::from(&path[..path.len() - 3])
        };
        return (prefix, OsString::from(".."));
    }

    if path.ends_with(separator) {
        return (PathBuf::from(path.as_ref()), OsString::new());
    }

    if let Some(index) = path.rfind(separator) {
        let prefix = if index == 0 {
            separator.to_string()
        } else {
            path[..index].to_owned()
        };
        return (PathBuf::from(prefix), OsString::from(&path[index + 1..]));
    }

    (PathBuf::new(), OsString::from(path.as_ref()))
}

fn is_hidden_path(file_name: &OsStr) -> bool {
    file_name.to_string_lossy().starts_with('.')
}

fn parse_cli_args(args: impl IntoIterator<Item = OsString>) -> Result<CliOptions> {
    let cli = CliArgs::from_arg_matches_mut(
        &mut cli_command()
            .try_get_matches_from_mut(std::iter::once(OsString::from("kat")).chain(args))?,
    )?;
    if cli.line.is_some() && (cli.paths.len() != 1 || cli.paths[0].is_dir()) {
        bail!("--line requires a single file");
    }
    if cli.install_completion.is_some() || cli.install_shell_integration.is_some() {
        let option_name = if cli.install_completion.is_some() {
            "--install-completion"
        } else {
            "--install-shell-integration"
        };
        if cli.language.is_some()
            || cli.debug_timing
            || cli.image_width.is_some()
            || cli.image_height.is_some()
            || cli.image_fit != ImageFitArg::Contain
            || cli.image_background != ImageBackgroundArg::Terminal
        {
            bail!(
                "{option_name} cannot be combined with --language, --debug-timing, or image display options"
            );
        }
        if !cli.paths.is_empty() {
            bail!("{option_name} does not take input paths");
        }
    }
    let language = cli
        .language
        .as_deref()
        .map(kat::canonical_language_name)
        .transpose()?
        .map(str::to_owned);

    let mode = if cli.version {
        OutputMode::Version
    } else if cli.debug_ast {
        OutputMode::DebugAst
    } else if cli.debug_analysis {
        OutputMode::DebugAnalysis
    } else if cli.debug_semantics || cli.debug_shell_semantics {
        OutputMode::DebugSemantics
    } else if cli.debug_visual {
        OutputMode::DebugVisual
    } else if cli.debug_layout {
        OutputMode::DebugLayout
    } else if cli.debug_render_ops {
        OutputMode::DebugRenderOps
    } else if cli.debug_terminal {
        OutputMode::DebugTerminal
    } else if cli.debug_image {
        OutputMode::DebugImage
    } else {
        OutputMode::Render
    };

    if cli.image_width == Some(0) {
        bail!("--image-width must be greater than zero");
    }
    if cli.image_height == Some(0) {
        bail!("--image-height must be greater than zero");
    }

    Ok(CliOptions {
        rex_config: cli.rex_config,
        no_resume: cli.no_resume,
        line: cli.line,
        mode,
        debug_timing: cli.debug_timing,
        image_width: cli.image_width,
        image_height: cli.image_height,
        image_fit: cli.image_fit,
        image_background: cli.image_background,
        hyperlinks: resolve_hyperlink_mode(cli.hyperlinks)?,
        icons: cli.icons,
        language,
        install_completion: cli.install_completion,
        install_shell_integration: cli.install_shell_integration,
        cwd_file: cli.cwd_file,
        stdin: cli.stdin,
        paths: cli.paths,
    })
}

fn resolve_hyperlink_mode(cli_mode: Option<HyperlinkMode>) -> Result<HyperlinkMode> {
    if let Some(mode) = cli_mode {
        return Ok(mode);
    }

    let Some(env_mode) = env::var_os("KAT_HYPERLINKS") else {
        return Ok(HyperlinkMode::Auto);
    };
    let env_mode = env_mode.to_string_lossy();
    HyperlinkMode::from_str(&env_mode, true)
        .map_err(|_| anyhow::anyhow!("KAT_HYPERLINKS must be auto, always, or never"))
}

fn completion_install_path(shell: CompletionShell) -> Result<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let xdg_config_home = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let xdg_data_home = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    completion_install_path_from_env(
        shell,
        home.as_deref(),
        xdg_config_home.as_deref(),
        xdg_data_home.as_deref(),
    )
}

fn completion_install_path_from_env(
    shell: CompletionShell,
    home: Option<&Path>,
    xdg_config_home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Result<PathBuf> {
    let home = home.context("could not determine home directory for completion install")?;
    let path = match shell {
        CompletionShell::Fish => xdg_config_home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".config"))
            .join("fish/completions")
            .join(shell.script_file_name()),
        CompletionShell::Bash => xdg_data_home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("bash-completion/completions")
            .join(shell.script_file_name()),
        CompletionShell::Zsh => xdg_data_home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("zsh/site-functions")
            .join(shell.script_file_name()),
    };
    Ok(path)
}

fn completion_registration_script(shell: CompletionShell) -> Result<String> {
    completion_registration_script_for(shell, "kat")
}

fn completion_registration_script_for(
    shell: CompletionShell,
    command_name: &str,
) -> Result<String> {
    if matches!(shell, CompletionShell::Fish) {
        return Ok(format!(
            "\
function __kat_complete
    set -l kat_bin (builtin type --force-path {command_name})
    test -n \"$kat_bin\"; or return

    COMPLETE=fish \"$kat_bin\" -- (commandline --current-process --tokenize --cut-at-cursor) (commandline --current-token)
end

complete --keep-order --exclusive --command {command_name} --arguments \"(__kat_complete)\"
"
        ));
    }

    let mut buf = Vec::new();
    write_completion_registration(shell.env_completer(), "__KAT_COMPLETER__", &mut buf)
        .context("failed to generate completion registration")?;
    let script =
        String::from_utf8(buf).context("generated completion script was not valid UTF-8")?;
    Ok(match shell {
        CompletionShell::Bash => script
            .replace(
                "    local words=(\"${COMP_WORDS[@]}\")",
                &format!(
                    "\
    local kat_bin
    kat_bin=$(builtin type -P {command_name}) || return
    [[ -n \"$kat_bin\" ]] || return
    local words=(\"${{COMP_WORDS[@]}}\")"
                ),
            )
            .replace("\"__KAT_COMPLETER__\" --", "\"$kat_bin\" --"),
        CompletionShell::Zsh => script
            .replace(
                "function _clap_dynamic_completer_kat() {\n",
                &format!(
                    "\
function _clap_dynamic_completer_kat() {{
    local kat_bin
    kat_bin=\"$(builtin whence -p {command_name})\" || return
    [[ -n \"$kat_bin\" ]] || return
"
                ),
            )
            .replace("__KAT_COMPLETER__ --", "\"$kat_bin\" --"),
        CompletionShell::Fish => unreachable!("fish completion script is generated above"),
    })
}

fn install_completion(shell: CompletionShell) -> Result<String> {
    let destination = completion_install_path(shell)?;
    let script = completion_registration_script(shell)?;
    install_completion_script(shell, &destination, &script)
}

fn install_completion_script(
    shell: CompletionShell,
    destination: &Path,
    script: &str,
) -> Result<String> {
    let parent = destination.parent().with_context(|| {
        format!(
            "completion install target has no parent directory: {}",
            destination.display()
        )
    })?;
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create completion directory {}", parent.display()))?;
    fs::write(destination, script).with_context(|| {
        format!(
            "failed to write {} completion to {}",
            shell.name(),
            destination.display()
        )
    })?;

    let mut output = format!(
        "installed {} completion to {}\n",
        shell.name(),
        destination.display()
    );
    if matches!(shell, CompletionShell::Zsh) {
        output.push_str(&format!(
            "if zsh does not pick it up automatically, add {} to `fpath` and rerun `compinit`\n",
            parent.display()
        ));
    }
    Ok(output)
}

fn render_output(
    mode: OutputMode,
    language: Option<&str>,
    source_path: Option<&std::path::Path>,
    source: &str,
) -> Result<String> {
    match mode {
        OutputMode::Render => match language {
            Some(language_name) => kat::render_named_language(language_name, source),
            None => kat::render(source_path, source),
        },
        OutputMode::DebugAst => {
            let language_name = resolve_debug_language_name(language, source_path, source)?;
            let mut output = kat::debug_named_language_tree(&language_name, source)?;
            if !output.ends_with('\n') {
                output.push('\n');
            }
            Ok(output)
        }
        OutputMode::DebugAnalysis => render_debug_json(
            language,
            source_path,
            source,
            kat::debug_analysis_json,
            kat::debug_named_language_analysis_json,
        ),
        OutputMode::DebugSemantics => {
            let language_name = resolve_debug_language_name(language, source_path, source)?;
            let mut output = kat::debug_semantics(&language_name, source)?;
            if !output.ends_with('\n') {
                output.push('\n');
            }
            Ok(output)
        }
        OutputMode::DebugVisual => render_debug_json(
            language,
            source_path,
            source,
            kat::debug_visual_json,
            kat::debug_named_language_visual_json,
        ),
        OutputMode::DebugLayout => render_debug_json(
            language,
            source_path,
            source,
            kat::debug_layout_json,
            kat::debug_named_language_layout_json,
        ),
        OutputMode::DebugRenderOps => render_debug_json(
            language,
            source_path,
            source,
            kat::debug_render_ops_json,
            kat::debug_named_language_render_ops_json,
        ),
        OutputMode::DebugTerminal => render_debug_json(
            language,
            source_path,
            source,
            kat::debug_terminal_json,
            kat::debug_named_language_terminal_json,
        ),
        OutputMode::DebugImage => bail!("--debug-image requires an image file path"),
        OutputMode::Version => Ok(version_output()),
    }
}

fn render_debug_json(
    language: Option<&str>,
    source_path: Option<&std::path::Path>,
    source: &str,
    auto_debug: impl Fn(Option<&std::path::Path>, &str) -> Result<String>,
    named_debug: impl Fn(&str, &str) -> Result<String>,
) -> Result<String> {
    let mut output = match language {
        Some(language_name) => named_debug(language_name, source)?,
        None => auto_debug(source_path, source)?,
    };
    if !output.ends_with('\n') {
        output.push('\n');
    }
    Ok(output)
}

fn render_output_with_timing(
    options: &CliOptions,
    source_path: Option<&std::path::Path>,
    source: &str,
    timings: Option<&mut DebugTimingStats>,
) -> Result<RenderedSource> {
    if matches!(options.mode, OutputMode::Render) {
        let terminal_width = io::stdout().is_terminal().then(terminal_columns).flatten();
        let hyperlinks_enabled = render_hyperlinks_enabled(options);
        let render_options = kat::RenderOptions::terminal(hyperlinks_enabled);
        let prepared = match options.language.as_deref() {
            Some(language_name) => {
                kat::PreparedDocument::named_language(language_name, source, render_options)?
            }
            None => kat::PreparedDocument::detect(source_path, source, render_options)?,
        };
        let render_output = prepared.render(terminal_width);
        if let Some(timings) = timings {
            timings.render_pipeline.merge(&render_output.timings);
        }
        return Ok(RenderedSource {
            output: render_output.output,
            viewer_segment: Some(ViewerSegment::Prepared {
                path: source_path.map(std::path::Path::to_path_buf),
                document: Box::new(prepared),
                render_options,
                fingerprint: content_fingerprint(source.as_bytes()),
            }),
        });
    }

    Ok(RenderedSource {
        output: render_output(
            options.mode,
            options.language.as_deref(),
            source_path,
            source,
        )?,
        viewer_segment: None,
    })
}

fn render_hyperlinks_enabled(options: &CliOptions) -> bool {
    match options.hyperlinks {
        HyperlinkMode::Never => false,
        HyperlinkMode::Always => true,
        HyperlinkMode::Auto => {
            io::stdout().is_terminal()
                && env::var("TERM").map_or(true, |term| term != "dumb")
                && env::var_os("NO_COLOR").is_none()
        }
    }
}

fn resolve_debug_language_name(
    explicit_language: Option<&str>,
    source_path: Option<&std::path::Path>,
    source: &str,
) -> Result<String> {
    if let Some(language) = explicit_language {
        return Ok(language.to_owned());
    }

    kat::detected_language_name(source_path, source)
        .map(str::to_owned)
        .ok_or_else(|| {
            anyhow::anyhow!("could not detect language for debug output; pass --language <name>")
        })
}

fn version_output() -> String {
    let mut output = String::new();
    output.push_str(&format!("kat {}\n", build::PKG_VERSION));
    output.push_str(&format!("branch: {}\n", build::BRANCH));
    output.push_str(&format!("tag: {}\n", build::TAG));
    output.push_str(&format!("commit: {}\n", build::COMMIT_HASH));
    output.push_str(&format!("short-commit: {}\n", build::SHORT_COMMIT));
    output.push_str(&format!("commit-date: {}\n", build::COMMIT_DATE));
    output.push_str(&format!(
        "commit-author: {} <{}>\n",
        build::COMMIT_AUTHOR,
        build::COMMIT_EMAIL
    ));
    output.push_str(&format!("build-time: {}\n", build::BUILD_TIME));
    output.push_str(&format!("build-channel: {}\n", build::BUILD_RUST_CHANNEL));
    output.push_str(&format!("build-os: {}\n", build::BUILD_OS));
    output.push_str(&format!("build-target: {}\n", build::BUILD_TARGET));
    output.push_str(&format!("rust-version: {}\n", build::RUST_VERSION));
    output.push_str(&format!("rust-channel: {}\n", build::RUST_CHANNEL));
    output.push_str(&format!("cargo-version: {}\n", build::CARGO_VERSION));
    output.push_str(&format!("git-clean: {}\n", build::GIT_CLEAN));

    let git_status = build::GIT_STATUS_FILE.trim();
    if git_status.is_empty() {
        output.push_str("git-status: clean\n");
    } else {
        output.push_str("git-status:\n");
        for line in git_status.lines() {
            output.push_str("  ");
            output.push_str(line.trim_start());
            output.push('\n');
        }
    }

    output
}

fn build_output(options: &CliOptions) -> Result<BuiltOutput> {
    if matches!(options.mode, OutputMode::Version) {
        return Ok(BuiltOutput {
            output: version_output(),
            timings: options.debug_timing.then_some(DebugTimingStats::default()),
            contains_terminal_image: false,
            viewer_document: None,
        });
    }

    let mut timings = options.debug_timing.then_some(DebugTimingStats::default());

    if options.paths.is_empty() {
        if matches!(options.mode, OutputMode::DebugImage) {
            bail!("--debug-image requires an image file path");
        }
        let stdin = read_stdin().context("failed to read stdin")?;
        if let Some(timings) = timings.as_mut() {
            timings.files += 1;
            timings.input_bytes += stdin.len();
        }
        let rendered = render_output_with_timing(options, None, &stdin, timings.as_mut())?;
        if let Some(timings) = timings.as_mut() {
            timings.output_bytes = rendered.output.len();
        }
        return Ok(BuiltOutput {
            output: rendered.output,
            timings,
            contains_terminal_image: false,
            viewer_document: rendered.viewer_segment.map(|segment| ViewerDocument {
                segments: vec![segment],
            }),
        });
    }

    let mut output = String::new();
    let mut viewer_segments = Vec::new();
    let multiple_paths = options.paths.len() > 1;
    let mut contains_terminal_image = false;

    for (index, path) in options.paths.iter().enumerate() {
        let read_started_at = Instant::now();
        let bytes = read_bytes_from_path(path)?;
        if let Some(timings) = timings.as_mut() {
            timings.files += 1;
            timings.input_bytes += bytes.len();
            timings.read_source += read_started_at.elapsed();
        }
        if multiple_paths {
            let mut header = String::new();
            push_header(&mut header, &path.display().to_string(), index > 0);
            output.push_str(&header);
            viewer_segments.push(ViewerSegment::Plain(header));
        }
        if matches!(options.mode, OutputMode::DebugImage) {
            if !is_image_path(path.as_path(), &bytes) {
                bail!("{} is not a supported image file", path.display());
            }
            output.push_str(&terminal_image::debug_image_json(
                path.as_path(),
                &bytes,
                io::stdout().is_terminal(),
                image_render_options(options),
            )?);
            if !output.ends_with('\n') {
                output.push('\n');
            }
            continue;
        }
        if should_render_path_as_image(options, path.as_path(), &bytes) {
            let image_output = terminal_image::render_inline_image(
                path.as_path(),
                bytes,
                io::stdout().is_terminal(),
                image_render_options(options),
            )?;
            contains_terminal_image |= image_output.contains_terminal_image;
            output.push_str(&image_output.output);
            continue;
        }

        let source = String::from_utf8_lossy(&bytes).into_owned();
        // Include the working directory in detection and retain that context for
        // viewer reloads, without resolving symlinks or changing display labels.
        let detection_path = std::path::absolute(path)
            .with_context(|| format!("failed to make path '{}' absolute", path.display()))?;
        let mut rendered =
            render_output_with_timing(options, Some(&detection_path), &source, timings.as_mut())?;
        if let Some(ViewerSegment::Prepared { fingerprint, .. }) = rendered.viewer_segment.as_mut()
        {
            *fingerprint = content_fingerprint(&bytes);
        }
        output.push_str(&rendered.output);
        viewer_segments.extend(rendered.viewer_segment);
    }

    if let Some(timings) = timings.as_mut() {
        timings.output_bytes = output.len();
    }

    Ok(BuiltOutput {
        output,
        timings,
        contains_terminal_image,
        viewer_document: (!contains_terminal_image && !viewer_segments.is_empty()).then_some(
            ViewerDocument {
                segments: viewer_segments,
            },
        ),
    })
}

fn write_output(built_output: &mut BuiltOutput, options: &CliOptions) -> Result<()> {
    if matches!(options.mode, OutputMode::Render)
        && !built_output.contains_terminal_image
        && io::stdout().is_terminal()
        && let Some(viewer_document) = built_output.viewer_document.as_mut()
    {
        pager::run(options, viewer_document)
    } else {
        write_output_direct(&built_output.output)
    }
}

fn write_output_direct(output: &str) -> Result<()> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(output.as_bytes())
        .context("failed to write output")?;
    stdout.flush().context("failed to flush stdout")?;
    Ok(())
}

fn push_header(output: &mut String, label: &str, add_leading_newline: bool) {
    if add_leading_newline {
        output.push('\n');
    }
    output.push_str("==> ");
    output.push_str(label);
    output.push_str(" <==\n");
}

fn terminal_rows() -> Option<usize> {
    if let Some((_, Height(rows))) = terminal_size() {
        return Some(usize::from(rows).max(1));
    }

    env::var("LINES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|rows| *rows > 0)
}

fn terminal_columns() -> Option<usize> {
    if let Some((Width(columns), _)) = terminal_size() {
        return Some(usize::from(columns).max(1));
    }

    env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|columns| *columns > 0)
}

#[cfg(test)]
fn read_source_from_path(path: &PathBuf) -> Result<String> {
    let bytes = read_bytes_from_path(path)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_bytes_from_path(path: &PathBuf) -> Result<Vec<u8>> {
    if path.is_dir() {
        return Err(ReadSourceError::directory(path.clone()).into());
    }

    fs::read(path).map_err(|error| ReadSourceError::io(path.clone(), error).into())
}

fn should_render_path_as_image(options: &CliOptions, path: &Path, bytes: &[u8]) -> bool {
    matches!(options.mode, OutputMode::Render)
        && options.language.is_none()
        && is_image_path(path, bytes)
}

fn is_image_path(path: &Path, bytes: &[u8]) -> bool {
    terminal_image::detect_image_format(path, bytes).is_some()
}

fn image_render_options(options: &CliOptions) -> terminal_image::ImageRenderOptions {
    terminal_image::ImageRenderOptions {
        width_cells: options.image_width,
        height_cells: options.image_height,
        fit: options.image_fit.into(),
        background: options.image_background.into(),
        terminal_columns: io::stdout().is_terminal().then(terminal_columns).flatten(),
        terminal_rows: io::stdout().is_terminal().then(terminal_rows).flatten(),
    }
}

fn read_stdin() -> io::Result<String> {
    let mut buffer = String::new();
    io::stdin().read_to_string(&mut buffer)?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    fn viewer_text(viewer: &super::ViewerDocument) -> String {
        viewer
            .segments
            .iter()
            .map(|segment| match segment {
                super::ViewerSegment::Plain(text) => text.clone(),
                super::ViewerSegment::Prepared { document, .. } => document.render(Some(80)).output,
            })
            .collect()
    }

    #[test]
    fn rex_config_is_only_an_option_with_dashes() {
        let file = parse_cli_args([OsString::from("rex-config")]).unwrap();
        assert_eq!(file.paths, [PathBuf::from("rex-config")]);
        assert!(!file.rex_config);
        assert!(
            parse_cli_args([OsString::from("--rex-config")])
                .unwrap()
                .rex_config
        );
        assert!(parse_cli_args(["--rex-config", "file"].map(OsString::from)).is_err());
    }

    #[test]
    fn viewer_reload_detects_content_changes_and_is_atomic_on_failure() {
        let dir = unique_temp_dir("kat-reload");
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.txt");
        let second = dir.join("second.txt");
        fs::write(&first, "first old\n").unwrap();
        fs::write(&second, "second old\n").unwrap();
        let options = parse_cli_args([
            first.clone().into_os_string(),
            second.clone().into_os_string(),
        ])
        .unwrap();
        let mut viewer = super::build_output(&options)
            .unwrap()
            .viewer_document
            .unwrap();
        assert!(!viewer.reload(&options).unwrap());
        fs::write(&first, "first new\n").unwrap();
        fs::remove_file(&second).unwrap();
        assert!(viewer.reload(&options).is_err());
        assert!(viewer_text(&viewer).contains("first old"));
        fs::write(&second, "second new\n").unwrap();
        assert!(viewer.reload(&options).unwrap());
        let text = viewer_text(&viewer);
        assert!(text.contains("first new") && text.contains("second new"));
        assert!(!viewer.reload(&options).unwrap());
        fs::write(&first, b"invalid \xff\n").unwrap();
        assert!(viewer.reload(&options).unwrap());
        assert!(!viewer.reload(&options).unwrap());
        fs::write(&first, b"invalid \xfe\n").unwrap();
        assert!(
            viewer.reload(&options).unwrap(),
            "compare bytes before lossy UTF-8 decoding"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn viewer_reload_retains_stdin_segments() {
        let options = parse_cli_args([] as [OsString; 0]).unwrap();
        let rendered =
            super::render_output_with_timing(&options, None, "stdin snapshot\n", None).unwrap();
        let mut viewer = super::ViewerDocument {
            segments: vec![rendered.viewer_segment.unwrap()],
        };
        assert!(!viewer.reload(&options).unwrap());
        assert!(viewer_text(&viewer).contains("stdin snapshot"));
    }
    use std::{
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use clap::ValueEnum;
    use clap_complete::engine::complete;

    use super::{
        CliOptions, CompletionShell, DebugTimingStats, HyperlinkMode, IconMode, ImageBackgroundArg,
        ImageFitArg, OutputMode, cli_command, completion_command_for,
        completion_install_path_from_env, completion_registration_script, format_cli_error,
        install_completion_script, parse_cli_args, read_source_from_path, render_output,
        resolve_hyperlink_mode, version_output,
    };

    #[test]
    fn directory_path_reports_actionable_error() {
        let dir = unique_temp_dir("kat-directory-error");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));

        let error = read_source_from_path(&dir).expect_err("directory path should fail");
        let message = format!("{error:#}");
        assert!(
            message.contains("is a directory") && message.contains("pass a file path instead"),
            "unexpected error message: {message}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn missing_file_formats_as_single_line_cli_error() {
        let missing = unique_temp_dir("kat-missing-file").join("con");
        let error = read_source_from_path(&missing).expect_err("missing file should fail");
        let message = format_cli_error(&error);

        assert!(
            message.contains("con':")
                && message.contains("No such file or directory")
                && message.contains("(os error 2)"),
            "unexpected missing-file cli error: {message}"
        );
    }

    #[test]
    fn directory_error_keeps_actionable_cli_message() {
        let dir = unique_temp_dir("kat-directory-cli-error");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));

        let error = read_source_from_path(&dir).expect_err("directory path should fail");
        let message = format_cli_error(&error);
        assert!(
            message.contains("is a directory") && message.contains("pass a file path instead"),
            "unexpected cli error message: {message}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time before unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{nanos}"))
    }

    #[test]
    fn parses_debug_shell_semantics_language_and_path() {
        let options = parse_cli_args([
            OsString::from("--debug-shell-semantics"),
            OsString::from("--language"),
            OsString::from("fish"),
            OsString::from("testdata/fixtures/fish/rich.fish"),
        ])
        .expect("failed to parse cli args");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugSemantics,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: Some("fish".to_owned()),
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("testdata/fixtures/fish/rich.fish")],
            }
        );
    }

    #[test]
    fn parses_debug_semantics_language_and_path() {
        let options = parse_cli_args([
            OsString::from("--debug-semantics"),
            OsString::from("--language=regex"),
            OsString::from("pattern.re"),
        ])
        .expect("failed to parse cli args");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugSemantics,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: Some("regex".to_owned()),
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("pattern.re")],
            }
        );
    }

    #[test]
    fn parses_debug_analysis_flag() {
        let options = parse_cli_args([
            OsString::from("--debug-analysis"),
            OsString::from("docs/architecture.md"),
        ])
        .expect("failed to parse debug analysis flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugAnalysis,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("docs/architecture.md")],
            }
        );
    }

    #[test]
    fn parses_debug_visual_flag() {
        let options = parse_cli_args([
            OsString::from("--debug-visual"),
            OsString::from("--language"),
            OsString::from("markdown"),
            OsString::from("notes.md"),
        ])
        .expect("failed to parse debug visual flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugVisual,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: Some("markdown".to_owned()),
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("notes.md")],
            }
        );
    }

    #[test]
    fn parses_debug_layout_flag() {
        let options =
            parse_cli_args([OsString::from("--debug-layout"), OsString::from("notes.md")])
                .expect("failed to parse debug layout flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugLayout,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("notes.md")],
            }
        );
    }

    #[test]
    fn parses_debug_render_ops_flag() {
        let options = parse_cli_args([
            OsString::from("--debug-render-ops"),
            OsString::from("notes.md"),
        ])
        .expect("failed to parse debug render ops flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugRenderOps,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("notes.md")],
            }
        );
    }

    #[test]
    fn parses_debug_terminal_flag() {
        let options = parse_cli_args([
            OsString::from("--debug-terminal"),
            OsString::from("notes.md"),
        ])
        .expect("failed to parse debug terminal flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::DebugTerminal,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("notes.md")],
            }
        );
    }

    #[test]
    fn parses_hyperlink_mode() {
        let options = parse_cli_args([
            OsString::from("--hyperlinks=never"),
            OsString::from("README.md"),
        ])
        .expect("failed to parse hyperlink mode");

        assert_eq!(options.hyperlinks, HyperlinkMode::Never);
    }

    #[test]
    fn resolves_explicit_hyperlink_mode_before_environment() {
        assert_eq!(
            resolve_hyperlink_mode(Some(HyperlinkMode::Always)).expect("explicit mode"),
            HyperlinkMode::Always
        );
        assert_eq!(
            HyperlinkMode::from_str("never", true).expect("value enum should parse"),
            HyperlinkMode::Never
        );
    }

    #[test]
    fn parses_image_display_options() {
        let options = parse_cli_args([
            OsString::from("--image-width=80"),
            OsString::from("--image-height"),
            OsString::from("30"),
            OsString::from("--image-fit=original"),
            OsString::from("--image-background=checker"),
            OsString::from("image.tiff"),
        ])
        .expect("failed to parse image display options");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::Render,
                debug_timing: false,
                image_width: Some(80),
                image_height: Some(30),
                image_fit: ImageFitArg::Original,
                image_background: ImageBackgroundArg::Checker,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("image.tiff")],
            }
        );
    }

    #[test]
    fn parses_version_flag() {
        let options =
            parse_cli_args([OsString::from("--version")]).expect("failed to parse version flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::Version,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![],
            }
        );
    }

    #[test]
    fn parses_install_completion_flag() {
        let options = parse_cli_args([
            OsString::from("--install-completion"),
            OsString::from("bash"),
        ])
        .expect("failed to parse completion install flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::Render,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: Some(CompletionShell::Bash),
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![],
            }
        );
    }

    #[test]
    fn install_completion_rejects_render_flags() {
        let error = parse_cli_args([
            OsString::from("--install-completion"),
            OsString::from("fish"),
            OsString::from("--language"),
            OsString::from("rust"),
        ])
        .expect_err("install completion should reject render flags");

        assert!(
            format!("{error:#}").contains("--install-completion cannot be combined"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn install_completion_rejects_input_paths() {
        let error = parse_cli_args([
            OsString::from("--install-completion"),
            OsString::from("fish"),
            OsString::from("src/main.rs"),
        ])
        .expect_err("install completion should reject input paths");

        assert!(
            format!("{error:#}").contains("--install-completion does not take input paths"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn parses_debug_timing_flag() {
        let options = parse_cli_args([
            OsString::from("--debug-timing"),
            OsString::from("src/main.rs"),
        ])
        .expect("failed to parse debug timing flag");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::Render,
                debug_timing: true,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: None,
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![PathBuf::from("src/main.rs")],
            }
        );
    }

    #[test]
    fn rejects_unknown_explicit_language_during_cli_parse() {
        let error = parse_cli_args([OsString::from("--language"), OsString::from("janus")])
            .expect_err("unknown language should fail during cli parse");

        assert!(
            format!("{error:#}").contains("unknown language"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn normalizes_language_alias_during_cli_parse() {
        let options = parse_cli_args([OsString::from("--language"), OsString::from("py")])
            .expect("python alias should parse");

        assert_eq!(
            options,
            CliOptions {
                rex_config: false,
                no_resume: false,
                line: None,
                mode: OutputMode::Render,
                debug_timing: false,
                image_width: None,
                image_height: None,
                image_fit: ImageFitArg::Contain,
                image_background: ImageBackgroundArg::Terminal,
                hyperlinks: HyperlinkMode::Auto,
                icons: IconMode::Always,
                language: Some("python".to_owned()),
                install_completion: None,
                install_shell_integration: None,
                cwd_file: None,
                stdin: false,
                paths: vec![],
            }
        );
    }

    #[test]
    fn completion_install_path_prefers_xdg_directories() {
        let path = completion_install_path_from_env(
            CompletionShell::Fish,
            Some(Path::new("/tmp/home")),
            Some(Path::new("/tmp/config")),
            Some(Path::new("/tmp/data")),
        )
        .expect("fish completion path should resolve");
        assert_eq!(path, Path::new("/tmp/config/fish/completions/kat.fish"));

        let path = completion_install_path_from_env(
            CompletionShell::Bash,
            Some(Path::new("/tmp/home")),
            Some(Path::new("/tmp/config")),
            Some(Path::new("/tmp/data")),
        )
        .expect("bash completion path should resolve");
        assert_eq!(path, Path::new("/tmp/data/bash-completion/completions/kat"));
    }

    #[test]
    fn completion_install_path_falls_back_to_home_defaults() {
        let path = completion_install_path_from_env(
            CompletionShell::Zsh,
            Some(Path::new("/tmp/home")),
            None,
            None,
        )
        .expect("zsh completion path should resolve");
        assert_eq!(
            path,
            Path::new("/tmp/home/.local/share/zsh/site-functions/_kat")
        );
    }

    #[test]
    fn bash_completion_registration_resolves_external_command_from_path() {
        let script = completion_registration_script(CompletionShell::Bash)
            .expect("bash completion registration should render");

        assert!(
            script.contains("COMPLETE=\"bash\"")
                && script.contains("kat_bin=$(builtin type -P kat) || return")
                && script.contains("\"$kat_bin\" --")
                && script.contains("complete -o nospace"),
            "unexpected registration script: {script}"
        );
    }

    #[test]
    fn fish_completion_registration_resolves_external_command_from_path() {
        let script = completion_registration_script(CompletionShell::Fish)
            .expect("fish completion registration should render");

        assert!(
            script.contains("builtin type --force-path kat")
                && script.contains("COMPLETE=fish \"$kat_bin\" --")
                && script.contains("complete --keep-order --exclusive --command kat"),
            "unexpected registration script: {script}"
        );
    }

    #[test]
    fn zsh_completion_registration_resolves_external_command_from_path() {
        let script = completion_registration_script(CompletionShell::Zsh)
            .expect("zsh completion registration should render");

        assert!(
            script.contains("kat_bin=\"$(builtin whence -p kat)\" || return")
                && script.contains("\"$kat_bin\" --")
                && script.contains("compdef _clap_dynamic_completer_kat kat"),
            "unexpected registration script: {script}"
        );
    }

    #[test]
    fn install_completion_writes_script_and_reports_destination() {
        let dir = unique_temp_dir("kat-install-completion");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));
        let destination = dir.join("kat");

        let output =
            install_completion_script(CompletionShell::Bash, &destination, "# bash completion\n")
                .expect("completion install should succeed");

        let written = fs::read_to_string(&destination).unwrap_or_else(|error| {
            panic!(
                "failed to read installed completion {}: {error}",
                destination.display()
            )
        });
        assert_eq!(written, "# bash completion\n");
        assert!(
            output.contains(destination.to_string_lossy().as_ref()),
            "expected install output to mention destination, got {output}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn version_output_includes_build_metadata() {
        let output = version_output();

        assert!(
            output.contains("kat ")
                && output.contains("commit:")
                && output.contains("build-time:")
                && output.contains("rust-version:")
                && output.contains("git-clean:"),
            "unexpected version output: {output}"
        );
    }

    #[test]
    fn debug_timing_format_is_machine_readable() {
        let report = DebugTimingStats {
            files: 2,
            input_bytes: 128,
            output_bytes: 256,
            read_source: Duration::from_millis(1),
            render_pipeline: kat::RenderTimings {
                detect_document_kind: Duration::from_millis(2),
                highlight: Duration::from_millis(3),
                analysis_parse: Duration::from_millis(1),
                semantic_overlays: Duration::from_millis(4),
                injection_regions: Duration::from_millis(5),
                nested_region_overlays: Duration::from_millis(6),
                layout: Duration::from_millis(1),
                render_styled_spans: Duration::from_millis(7),
            },
            write_output: Duration::from_millis(8),
            total: Duration::from_millis(36),
        };

        let output = report.format();
        for fragment in [
            "kat timing",
            "files=2",
            "input_bytes=128",
            "output_bytes=256",
            "read=1.000ms",
            "detect=2.000ms",
            "highlight=3.000ms",
            "analysis_parse=1.000ms",
            "semantic=4.000ms",
            "injections=5.000ms",
            "nested_overlays=6.000ms",
            "layout=1.000ms",
            "ansi_render=7.000ms",
            "pipeline=29.000ms",
            "write=8.000ms",
            "total=36.000ms",
        ] {
            assert!(
                output.contains(fragment),
                "expected debug timing output to contain {fragment}: {output}"
            );
        }
    }

    #[test]
    fn rejects_zero_image_dimensions() {
        let error = parse_cli_args([
            OsString::from("--image-width=0"),
            OsString::from("image.png"),
        ])
        .expect_err("zero image width should fail");

        assert!(
            format!("{error:#}").contains("--image-width must be greater than zero"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn debug_modes_require_only_one_flag() {
        let error = parse_cli_args([
            OsString::from("--debug-ast"),
            OsString::from("--debug-shell-semantics"),
        ])
        .expect_err("multiple debug flags should fail");

        assert!(
            format!("{error:#}").contains("cannot be used with"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn clap_command_configuration_is_valid() {
        cli_command().debug_assert();
    }

    #[test]
    fn positional_path_completion_includes_files_and_directories() {
        let dir = unique_temp_dir("kat-path-completion");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));
        let nested_dir = dir.join("nested");
        fs::create_dir_all(&nested_dir).unwrap_or_else(|error| {
            panic!(
                "failed to create nested temp dir {}: {error}",
                nested_dir.display()
            )
        });
        let nested_file = dir.join("notes.txt");
        fs::write(&nested_file, "kat\n").unwrap_or_else(|error| {
            panic!(
                "failed to write completion fixture {}: {error}",
                nested_file.display()
            )
        });

        let current = dir.join("n");
        let args = vec![OsString::from("kat"), current.into_os_string()];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("failed to compute completions");

        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().any(|value| value.ends_with("notes.txt")),
            "expected file completion, got {values:?}"
        );
        assert!(
            values.iter().any(|value| value.ends_with("nested/")),
            "expected directory completion, got {values:?}"
        );
        assert!(
            values
                .iter()
                .all(|value| !value.ends_with("/.") && !value.ends_with("/..")),
            "expected dot navigation entries to stay hidden, got {values:?}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn path_completion_matches_case_insensitively() {
        let dir = unique_temp_dir("kat-casefold-path-completion");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));
        let readme = dir.join("README.md");
        fs::write(&readme, "# kat\n").unwrap_or_else(|error| {
            panic!(
                "failed to write completion fixture {}: {error}",
                readme.display()
            )
        });

        let current = dir.join("read");
        let args = vec![OsString::from("kat"), current.into_os_string()];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("failed to compute case-insensitive completions");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().any(|value| value.ends_with("README.md")),
            "expected lowercase prefix to match uppercase file names, got {values:?}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn path_completion_falls_back_to_case_insensitive_substring_matches() {
        let dir = unique_temp_dir("kat-substring-path-completion");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));
        let cargo_toml = dir.join("Cargo.toml");
        fs::write(&cargo_toml, "[package]\nname = \"kat\"\n").unwrap_or_else(|error| {
            panic!(
                "failed to write completion fixture {}: {error}",
                cargo_toml.display()
            )
        });

        let current = dir.join("toml");
        let args = vec![OsString::from("kat"), current.into_os_string()];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("failed to compute substring completions");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().any(|value| value.ends_with("Cargo.toml")),
            "expected substring completion to match Cargo.toml, got {values:?}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn path_completion_keeps_prefix_matches_ahead_of_substring_matches() {
        let dir = unique_temp_dir("kat-path-completion-priority");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));
        let prefix_match = dir.join("tom-preview.txt");
        fs::write(&prefix_match, "theme = true\n").unwrap_or_else(|error| {
            panic!(
                "failed to write completion fixture {}: {error}",
                prefix_match.display()
            )
        });
        let substring_match = dir.join("Cargo.toml");
        fs::write(&substring_match, "[package]\nname = \"kat\"\n").unwrap_or_else(|error| {
            panic!(
                "failed to write completion fixture {}: {error}",
                substring_match.display()
            )
        });

        let current = dir.join("tom");
        let args = vec![OsString::from("kat"), current.into_os_string()];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("failed to compute prioritized completions");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        let prefix_index = values
            .iter()
            .position(|value| value.ends_with("tom-preview.txt"))
            .expect("expected prefix match to be present");
        let substring_index = values
            .iter()
            .position(|value| value.ends_with("Cargo.toml"))
            .expect("expected substring match to be present");
        assert!(
            prefix_index < substring_index,
            "expected prefix matches to outrank substring matches, got {values:?}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn dot_path_completion_does_not_panic() {
        let args = vec![OsString::from("kat"), OsString::from(".")];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("dot completion should work");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().all(|value| value != "." && value != "../"),
            "expected dot navigation entries to stay hidden, got {values:?}"
        );
    }

    #[test]
    fn dot_prefix_completion_prefers_hidden_entries() {
        let dir = unique_temp_dir("kat-dot-path-completion");
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to create temp dir {}: {error}", dir.display()));
        let hidden_file = dir.join(".gitignore");
        fs::write(&hidden_file, "*\n").unwrap_or_else(|error| {
            panic!(
                "failed to write hidden completion fixture {}: {error}",
                hidden_file.display()
            )
        });
        let visible_file = dir.join("visible.txt");
        fs::write(&visible_file, "kat\n").unwrap_or_else(|error| {
            panic!(
                "failed to write visible completion fixture {}: {error}",
                visible_file.display()
            )
        });

        let current = dir.join(".");
        let args = vec![OsString::from("kat"), current.into_os_string()];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("dot-prefix completion should work");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().any(|value| value.ends_with(".gitignore")),
            "expected hidden file completion, got {values:?}"
        );
        assert!(
            values.iter().all(|value| !value.ends_with("visible.txt")),
            "expected visible files to stay out of dot-prefix completion, got {values:?}"
        );
        assert!(
            values
                .iter()
                .all(|value| !value.ends_with("/.") && !value.ends_with("/./")),
            "expected current-directory navigation entries to stay hidden, got {values:?}"
        );

        fs::remove_dir_all(&dir)
            .unwrap_or_else(|error| panic!("failed to clean temp dir {}: {error}", dir.display()));
    }

    #[test]
    fn empty_input_completion_prefers_paths_over_options() {
        let args = vec![OsString::from("kat"), OsString::from("")];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("failed to compute completions for empty input");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().all(|value| {
                value != "--help"
                    && value != "--version"
                    && value != "--language"
                    && value != "--stdin"
                    && value != "--debug-ast"
                    && value != "--debug-semantics"
                    && value != "--debug-shell-semantics"
                    && value != "-"
            }),
            "expected empty-input completion to stay path-oriented, got {values:?}"
        );
    }

    #[test]
    fn dash_prefixed_input_completion_includes_options() {
        let args = vec![OsString::from("kat"), OsString::from("-")];
        let completions = complete(&mut completion_command_for(&args), args.clone(), 1, None)
            .expect("failed to compute option completions");
        let values = completions
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            values.iter().any(|value| value == "-h")
                && values.iter().any(|value| value == "-V")
                && values.iter().any(|value| value == "--stdin"),
            "expected dash-prefixed completion to include options, got {values:?}"
        );
        assert!(
            values.iter().all(|value| {
                value != "--debug-ast"
                    && value != "--debug-semantics"
                    && value != "--debug-shell-semantics"
            }),
            "expected debug flags to stay hidden from option completion, got {values:?}"
        );
    }

    #[test]
    fn debug_semantics_renders_structured_output() {
        let output = render_output(
            OutputMode::DebugSemantics,
            Some("fish"),
            None,
            "function watch --argument-names theme\n    status current-filename\nend\n",
        )
        .expect("failed to render semantic overlay output");

        assert!(
            output.contains("variable.parameter") && output.contains("keyword.directive"),
            "unexpected debug semantics output: {output}"
        );
    }

    #[test]
    fn debug_ast_renders_tree_output() {
        let output = render_output(
            OutputMode::DebugAst,
            Some("bash"),
            None,
            "printf '%s\\n' \"$HOME\"\n",
        )
        .expect("failed to render ast debug output");

        assert!(
            output.contains("(program") && output.contains("(command"),
            "unexpected debug ast output: {output}"
        );
    }

    #[test]
    fn render_mode_respects_explicit_language_override() {
        let source = "printf '%s\\n' \"$HOME\"\n";
        let source_path = Path::new("notes.txt");

        let output = render_output(OutputMode::Render, Some("bash"), Some(source_path), source)
            .expect("explicit render language should succeed");

        assert_eq!(
            output,
            kat::highlight_bash(source).expect("bash highlighting should succeed")
        );
    }

    #[test]
    fn render_mode_rejects_unknown_explicit_language() {
        let error = render_output(
            OutputMode::Render,
            Some("not_a_real_language"),
            None,
            "kat\n",
        )
        .expect_err("unknown explicit render language should fail");

        assert!(
            format!("{error:#}").contains("unknown language"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn render_mode_normalizes_explicit_language_aliases() {
        let source = "def answer() -> int:\n    return 42\n";

        let output = render_output(
            OutputMode::Render,
            Some("py"),
            Some(Path::new("notes.txt")),
            source,
        )
        .expect("python alias should resolve");

        assert_eq!(
            output,
            kat::highlight_python(source).expect("python highlighting should succeed")
        );
    }

    #[test]
    fn debug_modes_reject_unknown_explicit_language() {
        let error = render_output(
            OutputMode::DebugAst,
            Some("not_a_real_language"),
            None,
            "kat\n",
        )
        .expect_err("unknown explicit debug language should fail");

        assert!(
            format!("{error:#}").contains("unknown language"),
            "unexpected error: {error:#}"
        );
    }
}
