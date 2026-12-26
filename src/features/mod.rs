pub mod browse;
pub mod decision;
pub mod registry;
#[cfg(unix)]
pub mod script;
#[cfg(windows)]
pub mod script {
    pub async fn run(
        _: &super::registry::Script,
        _: &std::path::Path,
        _: &serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!("registered scripts require Unix process groups")
    }
}
pub mod search;
