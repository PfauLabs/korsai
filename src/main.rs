use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

fn write_stdout(text: &str, success: ExitCode) -> ExitCode {
    if let Err(error) = std::io::stdout().write_all(text.as_bytes())
        && error.kind() != std::io::ErrorKind::BrokenPipe
    {
        eprintln!("korsai: failed to write output: {error}");
        return ExitCode::from(2);
    }
    success
}

fn exit_for(report: &korsai::Report) -> ExitCode {
    if report.partial.is_some() {
        ExitCode::from(2)
    } else if report.diagnostics.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn main() -> ExitCode {
    if let Some(code) = korsai::units::answer() {
        return code;
    }
    let mut args = std::env::args_os().peekable();
    let cargo_subcommand = args.next().is_some_and(|argv0| {
        Path::new(&argv0)
            .file_stem()
            .is_some_and(|stem| stem == "cargo-korsai")
    });
    if cargo_subcommand && args.peek().is_some_and(|arg| arg == "korsai") {
        args.next();
    }
    let (request, configuration) = match korsai::parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("korsai: {error}\n\n{}", korsai::USAGE);
            return ExitCode::from(2);
        }
    };
    match request {
        korsai::Request::Help => write_stdout(&format!("{}\n", korsai::USAGE), ExitCode::SUCCESS),
        korsai::Request::Version => write_stdout(
            &format!("korsai {}\n", env!("CARGO_PKG_VERSION")),
            ExitCode::SUCCESS,
        ),
        korsai::Request::Setup => match korsai::setup(&configuration) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("korsai: {error}");
                ExitCode::from(2)
            }
        },
        korsai::Request::Fix(fixing) => match korsai::fix(&configuration, fixing) {
            Ok(fixed) => write_stdout(&korsai::render_fixed(&fixed), exit_for(&fixed.left)),
            Err(error) => {
                eprintln!("korsai: {error}");
                ExitCode::from(2)
            }
        },
        korsai::Request::Run => match korsai::check(&configuration) {
            Ok(report) => {
                if let Some(partial) = &report.partial {
                    eprintln!("korsai: {partial}");
                }
                if let Some(path) = &configuration.write_baseline {
                    eprintln!(
                        "korsai: recorded {} in {}",
                        korsai::counted(report.baselined, "finding"),
                        path.display()
                    );
                }
                match korsai::render(&configuration, &report) {
                    Ok(rendered) => write_stdout(&rendered, exit_for(&report)),
                    Err(error) => {
                        eprintln!("korsai: {error}");
                        ExitCode::from(2)
                    }
                }
            }
            Err(error) => {
                eprintln!("korsai: {error}");
                ExitCode::from(2)
            }
        },
    }
}
