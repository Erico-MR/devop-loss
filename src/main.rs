use clap::Parser;
use devop_loss::cli::{Cli, requires_tty};
use devop_loss::{commands, logging};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    logging::init(requires_tty(&cli));

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("error: cannot start async runtime: {err}");
            return std::process::ExitCode::from(1);
        }
    };

    let code = match commands::run(cli, runtime.handle()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            err.exit_code()
        }
    };
    std::process::ExitCode::from(code as u8)
}
