//! WebTransport echo spike: echoes bidirectional streams and datagrams.
//!
//! ```text
//! cargo run -p jdv-transport --features webtransport --example wt_echo -- [--port 4433] [--cert cert.pem --key key.pem]
//! ```
//!
//! Without `--cert`/`--key` it self-signs an ECDSA P-256 certificate valid for 14 days and prints its
//! SHA-256 hash for `serverCertificateHashes`. Test page: `examples/wt_echo.html`.

use std::error::Error;
use std::path::PathBuf;
use wtransport::endpoint::IncomingSession;
use wtransport::{Endpoint, Identity, ServerConfig};

#[derive(Debug, PartialEq)]
struct Args {
    port: u16,
    pem: Option<(PathBuf, PathBuf)>,
}

fn parse_args<I: Iterator<Item = String>>(mut it: I) -> Result<Args, String> {
    let (mut port, mut cert, mut key) = (4433u16, None, None);
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a value"))?;
        match a.as_str() {
            "--port" => port = v.parse().map_err(|e| format!("bad port: {e}"))?,
            "--cert" => cert = Some(PathBuf::from(v)),
            "--key" => key = Some(PathBuf::from(v)),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    match (cert, key) {
        (Some(c), Some(k)) => Ok(Args {
            port,
            pem: Some((c, k)),
        }),
        (None, None) => Ok(Args { port, pem: None }),
        _ => Err("--cert and --key go together".into()),
    }
}

async fn serve(incoming: IncomingSession) -> Result<(), Box<dyn Error>> {
    let conn = incoming.await?.accept().await?;
    loop {
        tokio::select! {
            s = conn.accept_bi() => {
                let (mut tx, mut rx) = s?;
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    while let Ok(Some(n)) = rx.read(&mut buf).await {
                        if tx.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    let _ = tx.finish().await;
                });
            }
            d = conn.receive_datagram() => {
                conn.send_datagram(d?.payload())?;
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args(std::env::args().skip(1))?;
    let identity = match &args.pem {
        Some((c, k)) => Identity::load_pemfiles(c, k).await?,
        None => {
            let id = Identity::self_signed_builder()
                .subject_alt_names(["localhost"])
                .from_now_utc()
                .validity_days(14)
                .build()?;
            println!(
                "serverCertificateHashes sha256: {}",
                id.certificate_chain().as_slice()[0].hash()
            );
            id
        }
    };
    let config = ServerConfig::builder()
        .with_bind_default(args.port)
        .with_identity(identity)
        .build();
    let endpoint = Endpoint::server(config)?;
    println!("listening on UDP {}", args.port);
    loop {
        let incoming = endpoint.accept().await;
        tokio::spawn(async move {
            if let Err(e) = serve(incoming).await {
                eprintln!("session ended: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(s: &[&str]) -> Result<Args, String> {
        parse_args(s.iter().map(|s| s.to_string()))
    }
    #[test]
    fn defaults_and_pem() {
        assert_eq!(
            p(&[]).unwrap(),
            Args {
                port: 4433,
                pem: None
            }
        );
        assert!(p(&["--cert", "a"]).is_err());
        assert_eq!(
            p(&["--port", "1", "--cert", "a", "--key", "b"])
                .unwrap()
                .port,
            1
        );
    }
}
