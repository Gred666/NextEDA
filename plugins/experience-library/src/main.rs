use anyhow::Result;
use nexteda_experience::mcp::ExperienceMcpServer;
use rmcp::ServiceExt;
use rmcp::transport::stdio;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("nexteda-experience {}", nexteda_experience::VERSION);
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let server = ExperienceMcpServer::new();
        let service = server.serve(stdio()).await?;
        service.waiting().await?;
        Ok(())
    })
}
