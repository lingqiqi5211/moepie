//! Only a configured issuer may supply the signing key.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: String,
}
pub(super) struct Token<'a> {
    signed: &'a [u8],
    signature: Vec<u8>,
    claims: Value,
    kid: String,
}
impl<'a> Token<'a> {
    pub fn parse(token: &'a str) -> Option<Self> {
        let (signed, signature) = token.rsplit_once('.')?;
        let (head, body) = signed.split_once('.')?;
        let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(head).ok()?).ok()?;
        if header.alg != "RS256" {
            return None;
        }
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()?;
        claims["iss"].as_str()?;
        Some(Self {
            signed: signed.as_bytes(),
            signature: URL_SAFE_NO_PAD.decode(signature).ok()?,
            claims,
            kid: header.kid,
        })
    }
    pub fn issuer(&self) -> &str {
        self.claims["iss"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches('/')
    }
    pub fn kid(&self) -> &str {
        &self.kid
    }
    pub fn verify(self, key: &SigningKey) -> Option<Value> {
        key.0
            .verify(&RSA_PKCS1_2048_8192_SHA256, self.signed, &self.signature)
            .ok()?;
        Some(self.claims)
    }
}

pub(super) struct SigningKey(RsaPublicKeyComponents<Vec<u8>>);
fn unsigned(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|&&b| b == 0).count()..]
}
impl SigningKey {
    pub fn parse(value: &Value) -> Option<Self> {
        if value["kty"] != "RSA"
            || !matches!(&value["use"], Value::Null) && value["use"] != "" && value["use"] != "sig"
        {
            return None;
        }
        let field = |name: &str| URL_SAFE_NO_PAD.decode(value[name].as_str()?).ok();
        let n = field("n")?;
        let e = field("e")?;
        if e.is_empty() || e.len() > 4 {
            return None;
        }
        let n = unsigned(&n);
        let e = unsigned(&e);
        if n.len() < 256 || n.len() == 256 && n[0] < 128 || e.is_empty() || e.len() == 1 && e[0] < 3
        {
            return None;
        }
        Some(Self(RsaPublicKeyComponents {
            n: n.to_vec(),
            e: e.to_vec(),
        }))
    }
}
