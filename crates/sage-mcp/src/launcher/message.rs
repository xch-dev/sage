use std::io;

use rmcp::{ErrorData, model::CallToolResult};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The same as over HTTP.
pub(crate) const MAX_REQUEST_LEN: usize = 4 * 1024 * 1024;
pub(crate) const MAX_ANSWER_LEN: usize = 32 * 1024 * 1024;

/// What Sage answers to a call.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LauncherAnswer {
    Result(CallToolResult),
    Error(ErrorData),
}

pub(crate) async fn write_message(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
    max_len: usize,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    let len = u32::try_from(bytes.len()).ok();
    let len = len.filter(|_| bytes.len() <= max_len);
    stream.write_u32(len.ok_or_else(too_long)?).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

pub(crate) async fn read_message<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
    max_len: usize,
) -> io::Result<T> {
    let len = stream.read_u32().await?;
    if len as usize > max_len {
        return Err(too_long());
    }
    // Grows with what arrives, rather than trusting the length.
    let mut bytes = Vec::new();
    stream.take(len.into()).read_to_end(&mut bytes).await?;
    if bytes.len() < len as usize {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the message is too long")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[tokio::test]
    async fn a_message_round_trips() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &json!({ "a": [1, 2] }), 11)
            .await
            .unwrap();
        let read: Value = read_message(&mut bytes.as_slice(), 11).await.unwrap();
        assert_eq!(read, json!({ "a": [1, 2] }));
    }

    #[tokio::test]
    async fn a_cut_off_or_oversized_message_is_an_error() {
        let mut cut: &[u8] = &[0, 0, 0, 9, b'1'];
        let error = read_message::<Value>(&mut cut, 9).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);

        let mut oversized: &[u8] = &[0, 0, 0, 2, b'1', b'1'];
        let error = read_message::<Value>(&mut oversized, 1).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let mut sent = Vec::new();
        let error = write_message(&mut sent, &11, 1).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(sent.is_empty());
    }
}
