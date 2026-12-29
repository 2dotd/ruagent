//! Refreshes the embedded models.dev snapshot (Go `go generate
//! ./pkg/modelsdev/...`). See `ruagent_platform::modelsdev::internal::gen`.

#[tokio::main]
async fn main() {
    ruagent_platform::modelsdev::internal::gen::main().await;
}
