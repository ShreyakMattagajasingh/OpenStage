//! Thin blocking HTTP layer over ureq 2. Request bodies (which carry codes,
//! verifiers and refresh tokens) are never logged or echoed into errors;
//! ureq itself redacts the `Authorization` header in its debug log.

use std::io::Read;

use crate::{Config, Error};

pub(crate) struct Http {
    agent: ureq::Agent,
}

/// Outcome of a request that reached the server.
pub(crate) struct Reply {
    pub status: u16,
    pub body: String,
}

pub(crate) enum StreamReply {
    Ok(Box<dyn Read + Send + Sync + 'static>),
    Status(Reply),
}

fn transport(e: ureq::Transport) -> Error {
    // URLs used by this crate never contain secrets, so the transport
    // message (which may include the URL) is safe to surface.
    Error::Network(e.to_string())
}

fn read_reply(resp: ureq::Response) -> Result<Reply, Error> {
    let status = resp.status();
    let body = resp
        .into_string()
        .map_err(|e| Error::Network(format!("reading response body: {e}")))?;
    Ok(Reply { status, body })
}

impl Http {
    pub fn new(cfg: &Config) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(cfg.connect_timeout)
            .timeout_read(cfg.read_timeout)
            .timeout_write(cfg.connect_timeout)
            .redirects(0)
            .user_agent(concat!("openstage-chatgpt/", env!("CARGO_PKG_VERSION")))
            .build();
        Self { agent }
    }

    fn finish(r: Result<ureq::Response, ureq::Error>) -> Result<Reply, Error> {
        match r {
            Ok(resp) => read_reply(resp),
            Err(ureq::Error::Status(_, resp)) => read_reply(resp),
            Err(ureq::Error::Transport(t)) => Err(transport(t)),
        }
    }

    pub fn post_form(&self, url: &str, fields: &[(&str, &str)]) -> Result<Reply, Error> {
        Self::finish(
            self.agent
                .post(url)
                .set("Accept", "application/json")
                .send_form(fields),
        )
    }

    pub fn get(&self, url: &str, bearer: Option<&str>) -> Result<Reply, Error> {
        let mut req = self.agent.get(url).set("Accept", "application/json");
        if let Some(t) = bearer {
            req = req.set("Authorization", &format!("Bearer {t}"));
        }
        Self::finish(req.call())
    }

    pub fn post_json_stream(
        &self,
        url: &str,
        bearer: &str,
        body: &serde_json::Value,
    ) -> Result<StreamReply, Error> {
        let bytes = serde_json::to_vec(body)
            .map_err(|e| Error::InvalidRequest(format!("serializing request: {e}")))?;
        let r = self
            .agent
            .post(url)
            .set("Authorization", &format!("Bearer {bearer}"))
            .set("Content-Type", "application/json")
            .set("Accept", "text/event-stream")
            .send_bytes(&bytes);
        match r {
            Ok(resp) => {
                if resp.status() == 200 {
                    Ok(StreamReply::Ok(resp.into_reader()))
                } else {
                    Ok(StreamReply::Status(read_reply(resp)?))
                }
            }
            Err(ureq::Error::Status(_, resp)) => Ok(StreamReply::Status(read_reply(resp)?)),
            Err(ureq::Error::Transport(t)) => Err(transport(t)),
        }
    }
}
