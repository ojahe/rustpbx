//! Minimal RESP2 TCP client shared by Redis/Valkey-backed cluster stores
//! (session registry, trunk leases and the SIP AOR locator).
//!
//! `redis://[[username]:password@]host:port[/db]` only; `rediss://` (TLS) is
//! rejected explicitly because no TLS client is bundled — front it with a
//! TLS-terminating proxy/provider endpoint when needed.

use std::future::Future;
use std::io;
use std::pin::Pin;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Parsed `redis://` endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedisEndpoint {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub db: Option<u8>,
}

impl RedisEndpoint {
    /// Parse a `redis://[[username]:password@]host:port[/db]` URL. TLS
    /// (`rediss://`) and unknown schemes are rejected explicitly.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let parsed = url::Url::parse(raw.trim())
            .map_err(|e| format!("invalid redis URL: {e}"))?;
        match parsed.scheme() {
            "redis" => {}
            "rediss" => {
                return Err(
                    "redis TLS URLs (rediss://) are not supported; use redis:// or a TLS-terminating proxy/provider endpoint"
                        .to_string(),
                );
            }
            other => {
                return Err(format!("unsupported redis URL scheme: {other}"));
            }
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "redis URL is missing a host".to_string())?
            .to_string();
        let port = parsed.port().unwrap_or(6379);
        let username = if parsed.username().is_empty() {
            None
        } else {
            Some(parsed.username().to_string())
        };
        let password = parsed.password().map(|p| p.to_string());
        let db = match parsed.path().trim_matches('/') {
            "" => None,
            db => Some(
                db.parse::<u8>()
                    .map_err(|_| format!("invalid redis database index: {db}"))?,
            ),
        };
        Ok(Self {
            host,
            port,
            username,
            password,
            db,
        })
    }

    /// Socket address string (`host:port`, IPv6 bracketed).
    pub fn socket_addr(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug)]
pub enum Resp {
    Simple(String),
    Error(String),
    Integer(i64),
    Bulk(Option<Vec<u8>>),
    Array(Option<Vec<Resp>>),
}

pub fn encode_commands(commands: &[Vec<String>], out: &mut Vec<u8>) {
    for command in commands {
        out.extend_from_slice(format!("*{}\r\n", command.len()).as_bytes());
        for part in command {
            out.extend_from_slice(format!("${}\r\n", part.len()).as_bytes());
            out.extend_from_slice(part.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    }
}

pub fn cmd(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_string()).collect()
}

/// One persistent RESP2 connection. `AUTH`/`SELECT` are performed on connect.
pub struct Connection {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl Connection {
    pub async fn connect(endpoint: &RedisEndpoint) -> io::Result<Self> {
        let addr = endpoint.socket_addr();
        let stream = TcpStream::connect(&addr).await?;
        let _ = stream.set_nodelay(true);
        let mut conn = Self {
            stream,
            buf: Vec::with_capacity(4096),
            pos: 0,
        };
        if let Some(password) = endpoint.password.as_deref() {
            let auth = match endpoint.username.as_deref() {
                Some(user) if !user.is_empty() && user != "default" => {
                    cmd(&["AUTH", user, password])
                }
                _ => cmd(&["AUTH", password]),
            };
            let replies = conn.roundtrip(&[auth]).await?;
            match replies.first() {
                Some(Resp::Simple(s)) if s == "OK" => {}
                Some(Resp::Error(e)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("redis AUTH failed: {e}"),
                    ));
                }
                other => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unexpected AUTH reply: {other:?}"),
                    ));
                }
            }
        }
        if let Some(db) = endpoint.db
            && db != 0
        {
            let replies = conn.roundtrip(&[cmd(&["SELECT", &db.to_string()])]).await?;
            match replies.first() {
                Some(Resp::Simple(s)) if s == "OK" => {}
                Some(Resp::Error(e)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("redis SELECT {db} failed: {e}"),
                    ));
                }
                other => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unexpected SELECT reply: {other:?}"),
                    ));
                }
            }
        }
        Ok(conn)
    }

    async fn fill(&mut self) -> io::Result<()> {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let mut tmp = [0u8; 4096];
        let n = self.stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "redis connection closed",
            ));
        }
        self.buf.extend_from_slice(&tmp[..n]);
        Ok(())
    }

    async fn read_line(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some(rel) = self.buf[self.pos..].iter().position(|&b| b == b'\n') {
                let end = self.pos + rel;
                let mut line = self.buf[self.pos..end].to_vec();
                self.pos = end + 1;
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            self.fill().await?;
        }
    }

    async fn read_exact_bytes(&mut self, len: usize) -> io::Result<Vec<u8>> {
        loop {
            let available = self.buf.len() - self.pos;
            if available >= len + 2 {
                let out = self.buf[self.pos..self.pos + len].to_vec();
                self.pos += len + 2;
                return Ok(out);
            }
            self.fill().await?;
        }
    }

    fn read_resp<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = io::Result<Resp>> + Send + 'a>> {
        Box::pin(async move {
            loop {
                let line = self.read_line().await?;
                if line.is_empty() {
                    continue;
                }
                let prefix = line[0];
                let rest = &line[1..];
                return match prefix {
                    b'+' => Ok(Resp::Simple(String::from_utf8_lossy(rest).into_owned())),
                    b'-' => Ok(Resp::Error(String::from_utf8_lossy(rest).into_owned())),
                    b':' => {
                        let text = String::from_utf8_lossy(rest);
                        let value = text.parse::<i64>().map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("invalid redis integer: {text}"),
                            )
                        })?;
                        Ok(Resp::Integer(value))
                    }
                    b'$' => {
                        let text = String::from_utf8_lossy(rest);
                        let len = text.parse::<i64>().map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("invalid redis bulk length: {text}"),
                            )
                        })?;
                        if len < 0 {
                            Ok(Resp::Bulk(None))
                        } else {
                            let bytes = self.read_exact_bytes(len as usize).await?;
                            Ok(Resp::Bulk(Some(bytes)))
                        }
                    }
                    b'*' => {
                        let text = String::from_utf8_lossy(rest);
                        let count = text.parse::<i64>().map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("invalid redis array length: {text}"),
                            )
                        })?;
                        if count < 0 {
                            Ok(Resp::Array(None))
                        } else {
                            let mut items = Vec::with_capacity(count as usize);
                            for _ in 0..count {
                                items.push(self.read_resp().await?);
                            }
                            Ok(Resp::Array(Some(items)))
                        }
                    }
                    other => Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unexpected redis RESP prefix byte: {other}"),
                    )),
                };
            }
        })
    }

    /// Pipeline `commands` on the connection and read one reply per command.
    pub async fn roundtrip(&mut self, commands: &[Vec<String>]) -> io::Result<Vec<Resp>> {
        let mut out = Vec::new();
        encode_commands(commands, &mut out);
        self.stream.write_all(&out).await?;
        let mut replies = Vec::with_capacity(commands.len());
        for _ in 0..commands.len() {
            replies.push(self.read_resp().await?);
        }
        Ok(replies)
    }
}
