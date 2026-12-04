use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::Path;

use clap::Args;
use fleet_web::{configured_address, Listener};

#[derive(Args)]
pub struct WebArgs {
    /// Listen on this address (default 127.0.0.1:9620). Port 0 chooses a free port.
    #[arg(long)]
    listen: Option<SocketAddr>,
}

pub fn run(args: WebArgs, root: &Path, mut output: io::StdoutLock<'_>) -> io::Result<()> {
    let address = configured_address(root, args.listen)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let listener = Listener::bind(root, address).await?;
            writeln!(output, "http://{}", listener.address())?;
            output.flush()?;
            drop(output);
            listener.serve().await
        })
}
