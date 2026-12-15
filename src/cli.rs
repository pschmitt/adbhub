use anyhow::{Context, Result};
use futures_util::StreamExt;

use crate::adb::DeviceView;
use crate::apps::RemoteApp;

pub struct HubClient {
    base: String,
    http: reqwest::Client,
}

impl HubClient {
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            http: reqwest::Client::new(),
        }
    }

    pub async fn devices(&self) -> Result<Vec<DeviceView>> {
        let url = format!("{}/api/devices", self.base);
        self.http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()?
            .json()
            .await
            .context("decoding /api/devices response")
    }

    pub async fn apps(&self, device: &str, refresh: bool) -> Result<Vec<RemoteApp>> {
        let url = format!("{}/api/devices/{device}/apps?refresh={refresh}", self.base);
        self.http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?
            .error_for_status()?
            .json()
            .await
            .context("decoding /api/devices/:id/apps response")
    }

    pub async fn declaroid_stream(&self, device: &str, apply: bool, enforce: bool) -> Result<()> {
        let resp = if apply {
            let url = format!(
                "{}/api/devices/{device}/declaroid/apply?enforce={enforce}",
                self.base
            );
            self.http.post(&url).send().await?
        } else {
            let url = format!("{}/api/devices/{device}/declaroid/diff", self.base);
            self.http.get(&url).send().await?
        }
        .error_for_status()?;

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_owned();
                buf.drain(..=pos);
                if let Some(data) = line.strip_prefix("data: ") {
                    if let Some(code) = data.strip_prefix("__EXIT__:") {
                        if code != "0" {
                            anyhow::bail!("declaroid exited with status {code}");
                        }
                    } else if let Some(err) = data.strip_prefix("__ERROR__:") {
                        anyhow::bail!("declaroid error: {err}");
                    } else {
                        println!("{data}");
                    }
                }
            }
        }
        Ok(())
    }
}
