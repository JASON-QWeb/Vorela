use anyhow::{Result, ensure};
use serde::Deserialize;
use tokio::process::Command;

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    #[default]
    Auto,
    Official,
    Mirror,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceDownload {
    source: Source,
    max_retries: Option<u8>,
    read_timeout: Option<u16>,
}

impl VoiceDownload {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.max_retries.unwrap_or(2) <= 5,
            "下载重试次数须在 0 至 5 之间"
        );
        ensure!(
            self.read_timeout.is_none_or(|t| (1..=300).contains(&t)),
            "下载读取超时须在 1 至 300 秒之间"
        );
        Ok(())
    }

    pub fn configure(&self, cmd: &mut Command) {
        let source = match self.source {
            Source::Auto => "auto",
            Source::Official => "official",
            Source::Mirror => "mirror",
        };
        cmd.env("VORELA_VOICE_SOURCE", source)
            .env(
                "VORELA_VOICE_RETRIES",
                self.max_retries.unwrap_or(2).to_string(),
            )
            // Use the HTTP transport so the requested read timeout applies to weight files.
            .env("HF_HUB_DISABLE_XET", "1");
        if let Some(timeout) = self.read_timeout {
            cmd.env("HF_HUB_DOWNLOAD_TIMEOUT", timeout.to_string());
        }
    }
}
