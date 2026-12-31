//! Minimal passive-mode FTP client used by the campaign CSV import.
//!
//! Only `ftp://` URLs are supported (no implicit/explicit TLS). The transfer
//! runs under a caller-provided timeout and is capped at 10 MiB, which is
//! plenty for campaign lists while bounding memory use.

use crate::error::{ApiError, ApiResult};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

const MAX_FTP_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtpUrl {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub path: String,
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            )
        {
            out.push(((high * 16) + low) as u8);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_ftp_url(input: &str) -> ApiResult<FtpUrl> {
    let trimmed = input.trim();
    let rest = trimmed
        .strip_prefix("ftp://")
        .ok_or_else(|| ApiError::BadRequest("ftp import url must start with ftp://".to_string()))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (Some(userinfo), hostport),
        None => (None, authority),
    };
    if hostport.is_empty() {
        return Err(ApiError::BadRequest("ftp url host is required".to_string()));
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            let port: u16 = port
                .parse()
                .map_err(|_| ApiError::BadRequest("invalid ftp port".to_string()))?;
            (host.to_string(), port)
        }
        _ => (hostport.to_string(), 21u16),
    };
    let (user, password) = match userinfo {
        Some(info) => match info.split_once(':') {
            Some((user, password)) => (percent_decode(user), percent_decode(password)),
            None => (percent_decode(info), String::new()),
        },
        None => ("anonymous".to_string(), "anonymous@".to_string()),
    };
    let path = percent_decode(&path);
    for value in [&host, &user, &password, &path] {
        if value.contains('\r') || value.contains('\n') {
            return Err(ApiError::BadRequest(
                "ftp url must not contain control characters".to_string(),
            ));
        }
    }
    Ok(FtpUrl {
        host,
        port,
        user,
        password,
        path,
    })
}

pub async fn fetch_bytes(url: &str, timeout: Duration) -> ApiResult<Vec<u8>> {
    let parsed = parse_ftp_url(url)?;
    tokio::time::timeout(timeout, fetch_inner(parsed))
        .await
        .map_err(|_| ApiError::Internal("ftp download timed out".to_string()))?
}

async fn read_response(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> ApiResult<(u16, String)> {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            return Err(ApiError::Internal("ftp connection closed".to_string()));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            text = trimmed.to_string();
        }
        let code = trimmed
            .get(..3)
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or_else(|| ApiError::Internal(format!("invalid ftp response: {trimmed}")))?;
        let multiline = trimmed.as_bytes().get(3) == Some(&b'-');
        if !multiline || trimmed.len() == 3 {
            return Ok((code, text));
        }
    }
}

async fn send_command(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    command: &str,
) -> ApiResult<()> {
    writer.write_all(command.as_bytes()).await?;
    writer.write_all(b"\r\n").await?;
    writer.flush().await?;
    Ok(())
}

async fn expect(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    accepted: &[u16],
    context: &str,
) -> ApiResult<(u16, String)> {
    let (code, text) = read_response(reader).await?;
    if !accepted.contains(&code) {
        return Err(ApiError::Internal(format!(
            "ftp {context} failed ({code}): {text}"
        )));
    }
    Ok((code, text))
}

fn parse_pasv(text: &str) -> ApiResult<(String, u16)> {
    let start = text
        .find('(')
        .ok_or_else(|| ApiError::Internal(format!("invalid ftp PASV response: {text}")))?;
    let end = text[start..]
        .find(')')
        .map(|offset| start + offset)
        .ok_or_else(|| ApiError::Internal(format!("invalid ftp PASV response: {text}")))?;
    let numbers: Vec<u16> = text[start + 1..end]
        .split(',')
        .map(|part| part.trim().parse::<u16>())
        .collect::<Result<_, _>>()
        .map_err(|_| ApiError::Internal(format!("invalid ftp PASV response: {text}")))?;
    if numbers.len() != 6 || numbers[..4].iter().any(|value| *value > 255) {
        return Err(ApiError::Internal(format!(
            "invalid ftp PASV response: {text}"
        )));
    }
    let host = numbers[..4]
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let port = numbers[4] * 256 + numbers[5];
    Ok((host, port))
}

async fn fetch_inner(url: FtpUrl) -> ApiResult<Vec<u8>> {
    let stream = TcpStream::connect((url.host.as_str(), url.port))
        .await
        .map_err(|e| ApiError::Internal(format!("ftp connect failed: {e}")))?;
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    expect(&mut reader, &[220], "greeting").await?;
    send_command(&mut writer, &format!("USER {}", url.user)).await?;
    let (code, _) = expect(&mut reader, &[230, 331], "USER").await?;
    if code == 331 {
        send_command(&mut writer, &format!("PASS {}", url.password)).await?;
        expect(&mut reader, &[230, 202], "PASS").await?;
    }
    send_command(&mut writer, "TYPE I").await?;
    expect(&mut reader, &[200], "TYPE").await?;
    send_command(&mut writer, "PASV").await?;
    let (_, pasv_text) = expect(&mut reader, &[227], "PASV").await?;
    let (data_host, data_port) = parse_pasv(&pasv_text)?;

    let data_stream = TcpStream::connect((data_host.as_str(), data_port))
        .await
        .map_err(|e| ApiError::Internal(format!("ftp data connect failed: {e}")))?;
    send_command(&mut writer, &format!("RETR {}", url.path)).await?;
    expect(&mut reader, &[125, 150], "RETR").await?;

    let mut bytes = Vec::new();
    data_stream
        .take(MAX_FTP_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| ApiError::Internal(format!("ftp data read failed: {e}")))?;
    if bytes.len() as u64 > MAX_FTP_BYTES {
        return Err(ApiError::BadRequest(
            "ftp CSV file exceeds the 10 MiB import limit".to_string(),
        ));
    }
    expect(&mut reader, &[226, 250], "transfer completion").await?;
    let _ = send_command(&mut writer, "QUIT").await;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }


    use super::*;

    #[test]
    fn parses_ftp_urls_with_credentials_and_defaults() {
        let parsed = parse_ftp_url("ftp://user:p%20w@example.com:2121/lists/a%20b.csv").must();
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.port, 2121);
        assert_eq!(parsed.user, "user");
        assert_eq!(parsed.password, "p w");
        assert_eq!(parsed.path, "/lists/a b.csv");

        let anonymous = parse_ftp_url("ftp://ftp.example.com").must();
        assert_eq!(anonymous.port, 21);
        assert_eq!(anonymous.user, "anonymous");
        assert_eq!(anonymous.path, "/");

        assert!(parse_ftp_url("http://example.com/a.csv").is_err());
    }

    #[test]
    fn parses_pasv_response() {
        let (host, port) = parse_pasv("227 Entering Passive Mode (127,0,0,1,195,80).").must();
        assert_eq!(host, "127.0.0.1");
        assert_eq!(port, 195 * 256 + 80);
        assert!(parse_pasv("227 bad").is_err());
    }
}
