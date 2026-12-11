//! CapCap-compatible request signing using RustCrypto primitives.
use base64::Engine;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use rsa::{Pkcs1v15Encrypt, RsaPublicKey, pkcs8::DecodePublicKey};
use sha2::Sha256;

/// Lowercase hexadecimal digest required by the service wire format.
pub fn md5_hex(bytes: &[u8]) -> String {
    format!("{:x}", Md5::digest(bytes))
}
/// Escape both SSML text and attribute values.
pub fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
/// Compute the CapCut control-request signature for a fixed device/time.
pub fn sign_header(url: &str, version: &str, time: &str, device: &str, platform: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let tail: String = path
        .chars()
        .rev()
        .take(7)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    md5_hex(format!("9e2c|{tail}|{platform}|{version}|{time}|{device}|11ac").as_bytes())
}
fn hmac(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(value);
    mac.finalize().into_bytes().to_vec()
}
fn sha(value: &[u8]) -> String {
    format!("{:x}", Sha256::digest(value))
}
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
/// Canonicalize the VOD query for AWS4-compatible signing.
pub fn canonical_query(url: &str) -> Result<String, String> {
    let parsed = url::Url::parse(url).map_err(|_| "Invalid upload URL".to_owned())?;
    let mut query: Vec<_> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query.sort();
    Ok(query
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&"))
}
/// Sign one VOD request using its temporary upload credentials.
pub fn vod_authorization(
    method: &str,
    url: &str,
    body: &[u8],
    access: &str,
    secret: &str,
    token: &str,
    date: &str,
) -> Result<String, String> {
    let day = date.get(..8).ok_or("Invalid signing date")?;
    let scope = format!("{day}/sdwdmwlll/vod/aws4_request");
    let signed = "x-amz-date;x-amz-security-token";
    let headers = format!("x-amz-date:{date}\nx-amz-security-token:{token}\n");
    let parsed = url::Url::parse(url).map_err(|_| "Invalid upload URL")?;
    let request = format!(
        "{method}\n{}\n{}\n{headers}\n{signed}\n{}",
        parsed.path(),
        canonical_query(url)?,
        sha(body)
    );
    let message = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        sha(request.as_bytes())
    );
    let key = hmac(
        &hmac(
            &hmac(
                &hmac(format!("AWS4{secret}").as_bytes(), day.as_bytes()),
                b"sdwdmwlll",
            ),
            b"vod",
        ),
        b"aws4_request",
    );
    let signature: String = hmac(&key, message.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!(
        "AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders={signed}, Signature={signature}"
    ))
}
/// Encrypt the service signing message using RustCrypto PKCS#1 v1.5.
pub fn encrypt_with_key(message: &[u8], pem: &str) -> Result<String, String> {
    let key = RsaPublicKey::from_public_key_pem(pem).map_err(|_| "Invalid CapCut public key")?;
    let encrypted = key
        .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, message)
        .map_err(|_| "CapCut payload signing failed")?;
    Ok(base64::engine::general_purpose::STANDARD.encode(encrypted))
}
/// Build and encrypt the TTS payload signature with the bundled public key.
pub fn tts_sign(ssml: &str, extra: &str, device: &str, app: &str) -> Result<String, String> {
    let message = format!(
        "appid:{app}&did:{device}&creditDisable:false&ssml:{}&extraInfo:{extra}",
        md5_hex(ssml.as_bytes())
    );
    encrypt_with_key(
        message.as_bytes(),
        include_str!("../../../../../assets/capcut/tts-public.pem"),
    )
}
