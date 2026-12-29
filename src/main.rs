#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = casterm::config::load(std::env::args())?;
    let cancel = tokio_util::sync::CancellationToken::new();
    casterm::app::run(cancel, cfg).await
}
