//! 按服务分流代理：
//! - 桌面端 Rust 请求（测试按钮 / 拉取模型 / 插件下载）直接通过 reqwest 支持 http(s):// 与 socks5(h)://；
//! - 后台 Python（urllib.request）原生只认 HTTP 代理，当用户填写 socks5:// 时，这里在本机起一个极简
//!   HTTP → SOCKS5 转发桥（127.0.0.1 随机端口），并按未勾选的服务构造 NO_PROXY 列表，使每项服务精准分流。

use crate::settings::Settings;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct Bridge {
    pub url: String,
    stop: Arc<AtomicBool>,
    addr: String,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.addr);
    }
}

/// 为后台 worker 计算 (HTTP_PROXY_URL, NO_PROXY, 可选的 SOCKS5→HTTP 本地桥)。
/// 没填代理或一个服务都没选时返回 None（后台清掉代理环境变量，全部直连）。
pub fn worker_proxy(st: &Settings) -> anyhow::Result<Option<(String, String, Option<Bridge>)>> {
    let raw = st.proxy_url.trim();
    let p = &st.proxy_services;
    let any = p.llm || p.tmdb || p.assrt || p.cola || p.qb || p.img || p.github;
    if raw.is_empty() || !any {
        return Ok(None);
    }

    let u = url::Url::parse(raw).map_err(|_| anyhow::anyhow!("代理地址格式不对：{raw}"))?;
    let (http_proxy, bridge) = match u.scheme() {
        "http" | "https" => (raw.to_string(), None),
        "socks5" | "socks5h" => {
            let b = start_socks5_bridge(&u)?;
            (b.url.clone(), Some(b))
        }
        s => anyhow::bail!("不支持的代理协议：{s}（支持 http://、https://、socks5://）"),
    };

    let mut no_proxy: Vec<String> = vec!["127.0.0.1".into(), "localhost".into(), "::1".into()];
    let mut skip = |hosts: &[&str]| {
        for h in hosts {
            if !h.is_empty() && !no_proxy.iter().any(|x| x.eq_ignore_ascii_case(h)) {
                no_proxy.push((*h).to_string());
            }
        }
    };

    if !p.llm {
        let base = if st.llm_base_url.trim().is_empty() {
            match st.llm_provider.as_str() {
                "gemini" => "https://generativelanguage.googleapis.com/v1beta/openai",
                "openai" => "https://api.openai.com/v1",
                _ => "https://api.deepseek.com",
            }
        } else {
            st.llm_base_url.trim()
        };
        if let Ok(lu) = url::Url::parse(base) {
            if let Some(h) = lu.host_str() {
                skip(&[h]);
            }
        }
    }
    if !p.tmdb {
        skip(&["api.themoviedb.org", "image.tmdb.org"]);
    }
    if !p.assrt {
        skip(&["api.assrt.net", "assrt.net"]);
    }
    if !p.cola {
        skip(&["www.colapt.com", "colapt.com", "tracker.colapt.com"]);
    }
    if !p.qb {
        if let Ok(qu) = url::Url::parse(st.qb_url.trim()) {
            if let Some(h) = qu.host_str() {
                skip(&[h]);
            }
        }
    }
    if !p.img {
        skip(&["api.imgbb.com", "i.ibb.co", "api.pixhost.to", "pixhost.to"]);
    }
    if !p.github {
        skip(&["github.com", "api.github.com", "raw.githubusercontent.com", "codeload.github.com"]);
    }

    Ok(Some((http_proxy, no_proxy.join(","), bridge)))
}

/// 把单个代理 URL 转成 Python / pip 可直接使用的 HTTP 代理（socks5:// 自动起本机桥接）。
pub fn for_python(raw: &str) -> anyhow::Result<(String, Option<Bridge>)> {
    let raw = raw.trim();
    let u = url::Url::parse(raw).map_err(|_| anyhow::anyhow!("代理地址格式不对：{raw}"))?;
    match u.scheme() {
        "http" | "https" => Ok((raw.to_string(), None)),
        "socks5" | "socks5h" => {
            let b = start_socks5_bridge(&u)?;
            Ok((b.url.clone(), Some(b)))
        }
        s => anyhow::bail!("不支持的代理协议：{s}（支持 http://、https://、socks5://）"),
    }
}

fn start_socks5_bridge(socks: &url::Url) -> anyhow::Result<Bridge> {
    let shost = socks.host_str().ok_or_else(|| anyhow::anyhow!("代理缺少主机名"))?.to_string();
    let sport = socks.port().unwrap_or(1080);
    let suser = if socks.username().is_empty() { None } else { Some(socks.username().to_string()) };
    let spass = socks.password().map(|s| s.to_string());

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let addr = format!("127.0.0.1:{port}");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if stop_bg.load(Ordering::Relaxed) {
                break;
            }
            let Ok(client) = conn else { continue };
            let (h, u, p) = (shost.clone(), suser.clone(), spass.clone());
            std::thread::spawn(move || {
                let _ = handle_client(client, &h, sport, u.as_deref(), p.as_deref());
            });
        }
    });

    Ok(Bridge { url: format!("http://{addr}"), stop, addr })
}

fn handle_client(
    client: TcpStream,
    socks_host: &str,
    socks_port: u16,
    user: Option<&str>,
    pass: Option<&str>,
) -> std::io::Result<()> {
    let _ = client.set_read_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(client.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 3 {
        return Ok(());
    }
    let (method, target, version) = (parts[0], parts[1], parts[2]);

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        headers.push(line);
    }

    let _ = client.set_read_timeout(None);
    let mut writer = client;

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target, 443);
        let Ok(mut up) = socks5_connect(socks_host, socks_port, user, pass, &host, port) else {
            let _ = writer.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n");
            return Ok(());
        };
        writer.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        writer.flush()?;
        let mut up_r = up.try_clone()?;
        let mut cli_w = writer.try_clone()?;
        let t = std::thread::spawn(move || {
            let _ = std::io::copy(&mut up_r, &mut cli_w);
            let _ = cli_w.shutdown(std::net::Shutdown::Write);
        });
        let _ = std::io::copy(&mut reader, &mut up);
        let _ = up.shutdown(std::net::Shutdown::Write);
        let _ = t.join();
    } else if let Ok(u) = url::Url::parse(target) {
        let host = u.host_str().unwrap_or("").to_string();
        let port = u.port_or_known_default().unwrap_or(80);
        let Ok(mut up) = socks5_connect(socks_host, socks_port, user, pass, &host, port) else {
            let _ = writer.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n");
            return Ok(());
        };
        let mut path = u.path().to_string();
        if let Some(q) = u.query() {
            path.push('?');
            path.push_str(q);
        }
        write!(up, "{method} {path} {version}\r\n")?;
        for h in headers {
            if !h.to_ascii_lowercase().starts_with("proxy-connection:") {
                up.write_all(h.as_bytes())?;
            }
        }
        up.write_all(b"\r\n")?;
        up.flush()?;
        let mut up_r = up.try_clone()?;
        let mut cli_w = writer.try_clone()?;
        let t = std::thread::spawn(move || {
            let _ = std::io::copy(&mut up_r, &mut cli_w);
            let _ = cli_w.shutdown(std::net::Shutdown::Write);
        });
        let _ = std::io::copy(&mut reader, &mut up);
        let _ = up.shutdown(std::net::Shutdown::Write);
        let _ = t.join();
    }
    Ok(())
}

fn split_host_port(s: &str, default_port: u16) -> (String, u16) {
    if let Some(rest) = s.strip_prefix('[') {
        if let Some((h, p)) = rest.split_once("]:") {
            return (h.to_string(), p.parse().unwrap_or(default_port));
        }
    }
    if let Some((h, p)) = s.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (s.to_string(), default_port)
}

fn socks5_connect(
    socks_host: &str,
    socks_port: u16,
    user: Option<&str>,
    pass: Option<&str>,
    dst_host: &str,
    dst_port: u16,
) -> std::io::Result<TcpStream> {
    let mut s = TcpStream::connect((socks_host, socks_port))?;
    s.set_read_timeout(Some(Duration::from_secs(15)))?;
    s.set_write_timeout(Some(Duration::from_secs(15)))?;

    if user.is_some() {
        s.write_all(&[0x05, 0x02, 0x00, 0x02])?;
    } else {
        s.write_all(&[0x05, 0x01, 0x00])?;
    }
    let mut rep = [0u8; 2];
    s.read_exact(&mut rep)?;
    if rep[0] != 0x05 || rep[1] == 0xff {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "socks5 auth rejected"));
    }
    if rep[1] == 0x02 {
        let u = user.unwrap_or("").as_bytes();
        let p = pass.unwrap_or("").as_bytes();
        let mut buf = Vec::with_capacity(3 + u.len() + p.len());
        buf.push(0x01);
        buf.push(u.len() as u8);
        buf.extend_from_slice(u);
        buf.push(p.len() as u8);
        buf.extend_from_slice(p);
        s.write_all(&buf)?;
        let mut arep = [0u8; 2];
        s.read_exact(&mut arep)?;
        if arep[1] != 0x00 {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "socks5 login failed"));
        }
    }

    let hb = dst_host.as_bytes();
    if hb.len() > 255 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "host too long"));
    }
    let mut req = Vec::with_capacity(7 + hb.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, hb.len() as u8]);
    req.extend_from_slice(hb);
    req.extend_from_slice(&dst_port.to_be_bytes());
    s.write_all(&req)?;

    let mut head = [0u8; 4];
    s.read_exact(&mut head)?;
    if head[1] != 0x00 {
        return Err(std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "socks5 connect failed"));
    }
    match head[3] {
        0x01 => { let mut b = [0u8; 6]; s.read_exact(&mut b)?; }
        0x03 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l)?;
            let mut b = vec![0u8; l[0] as usize + 2];
            s.read_exact(&mut b)?;
        }
        0x04 => { let mut b = [0u8; 18]; s.read_exact(&mut b)?; }
        _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad socks5 atyp")),
    }
    s.set_read_timeout(None)?;
    s.set_write_timeout(None)?;
    Ok(s)
}
