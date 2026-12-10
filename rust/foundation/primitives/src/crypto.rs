//! 通用加密原语单源(STACK_V1 S1.1,取代网关 `crypto.rs` 与 account
//! 宿主发件人密文域 的同构双实现):AES-256-GCM 信封 + 主密钥三级派生 +
//! SHA-256 摘要。密文 wire 形态与历史实现逐字节兼容
//! (`nonce(12B) || ciphertext+tag`),存量密文零迁移。
//!
//! 域纪律:明文/密文/主密钥一律不得入日志(C-6);AAD 由调用方绑定到
//! 具体实体域(`example:resource:{id}` / `example:secret:{id}` /
//! `example:sender:{id}` / `example:oauth:{provider}`),换域解密必败。
//! 除本模块外,全仓禁止直接使用 `Aes256Gcm`(审计 W3)。

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// GCM 标准 nonce 长度(96 bit)。
pub const NONCE_LEN: usize = 12;

/// 加密原语领域错误(稳定判别;调用方按「不可解即 fail-closed」处理,
/// 不得把错误细节与密文/主密钥拼接进日志)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CryptoError {
    /// AEAD 失败:主密钥不符 / AAD 不符 / 密文被篡改 / 密文形态非法。
    #[error("aead seal or open failed")]
    Aead,
    /// 解密成功但明文不是合法 UTF-8。
    #[error("decrypted plaintext is not valid utf-8")]
    PlaintextUtf8,
    /// 密钥/nonce 长度或 PEM 形态非法(配置错误,不得与「解密失败」混为一谈)。
    #[error("key material has an invalid length or encoding")]
    KeyFormat,
}

/// 主密钥派生(与历史实现逐字节一致,存量密文依赖此形态):
/// 32 字节 hex → 直取;base64 编码的 32 字节 → 直取;其余 → SHA-256 派生。
fn master_key(secret: &str) -> [u8; 32] {
    use base64::Engine as _;
    if let Ok(k) = hex::decode(secret.trim()) {
        if k.len() == 32 {
            return k.try_into().expect("32 bytes");
        }
    }
    if let Ok(k) = base64::engine::general_purpose::STANDARD.decode(secret.trim()) {
        if k.len() == 32 {
            return k.try_into().expect("32 bytes");
        }
    }
    Sha256::digest(secret.as_bytes()).into()
}

fn aead(secret: &str) -> Result<Aes256Gcm, CryptoError> {
    Aes256Gcm::new_from_slice(&master_key(secret)).map_err(|_| CryptoError::Aead)
}

/// 加密:输出 `nonce(12B) || ciphertext+tag`。AAD 绑定实体域。
pub fn seal(secret: &str, aad: &str, plain: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher = aead(secret)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let mut out = nonce_bytes.to_vec();
    out.extend(
        cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plain,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| CryptoError::Aead)?,
    );
    Ok(out)
}

/// 解密:主密钥不符 / AAD 不符 / 密文被篡改 / 短密文均返回
/// [`CryptoError::Aead`],调用方 fail-closed,零信息外泄。
pub fn open(secret: &str, aad: &str, cipher: &[u8]) -> Result<String, CryptoError> {
    if cipher.len() <= NONCE_LEN {
        return Err(CryptoError::Aead);
    }
    let (nonce, body) = cipher.split_at(NONCE_LEN);
    let aead = aead(secret)?;
    let plain = aead
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Aead)?;
    String::from_utf8(plain).map_err(|_| CryptoError::PlaintextUtf8)
}

/// 主密钥轮换重密封(PINNACLE_V1 D0 语义单源):旧钥解密 → 新钥再密封,
/// AAD 域不变;零明文外泄,失败由编排层 fail-closed 回滚整事务。
pub fn rotate(
    old_secret: &str,
    new_secret: &str,
    aad: &str,
    cipher: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let plain = open(old_secret, aad, cipher)?;
    seal(new_secret, aad, plain.as_bytes())
}

/// 外部协议侧的对称密钥 AEAD 解密(TELLUR_V1:微信 APIv3 回调 `resource`)。
///
/// 与本站 [`open`] 的唯一区别 = **密钥来源**:这里用对端下发的 APIv3 密钥(恒 32 字节
/// ASCII),nonce/AAD/密文形态由协议给出(密文 base64、tag 附在尾)。`Aes256Gcm` 仍只
/// 住本模块(W3 不破,支付适配器零直接依赖)。长度守卫先行:密钥或 nonce 长度不符 ⇒
/// `KeyFormat` —— 配置错误不得伪装成「解密失败」,两者的运维归因路径完全不同。
pub fn open_external_gcm(
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if key.len() != 32 || nonce.len() != NONCE_LEN {
        return Err(CryptoError::KeyFormat);
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::KeyFormat)?;
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CryptoError::Aead)
}

/// RSA-SHA256(PKCS#1 v1.5)签名 → 标准 base64。微信 APIv3 的 `Authorization` 与
/// 支付宝 `sign_type=RSA2` 共用这一枚原语(算法由协议规定,非自研;PKCS#1 v1.5 无
/// 随机量 ⇒ 同一密钥同一串必得同一签名,可被对端独立复算)。
/// 私钥接受 PKCS#8(`BEGIN PRIVATE KEY`)与 PKCS#1(`BEGIN RSA PRIVATE KEY`)两种 PEM
/// —— 支付宝工具链两边都产,只认一种会让管理员「贴进去就验不过」而无从归因。
pub fn rsa_sign_sha256_base64(private_pem: &str, message: &str) -> Result<String, CryptoError> {
    use base64::Engine as _;
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs1v15::SigningKey;
    use rsa::pkcs8::DecodePrivateKey;
    use rsa::signature::SignatureEncoding;
    use rsa::signature::Signer;
    use rsa::PrivateKey;
    use sha2::Sha256;

    let key = PrivateKey::from_pkcs8_pem(private_pem)
        .or_else(|_| PrivateKey::from_pkcs1_pem(private_pem))
        .map_err(|_| CryptoError::KeyFormat)?;
    let sig = SigningKey::<Sha256>::new(key).sign(message.as_bytes());
    Ok(base64::engine::general_purpose::STANDARD.encode(sig.to_bytes()))
}

/// RSA-SHA256 验签(支付宝异步通知 = 对端公钥公开验签轨)。`Ok(false)` = 签名不过;
/// `Err(KeyFormat)` = 公钥 PEM 形态非法(配置错误,与「对方签错了」分开归因)。
pub fn rsa_verify_sha256_base64(
    public_pem: &str,
    message: &str,
    signature_b64: &str,
) -> Result<bool, CryptoError> {
    use base64::Engine as _;
    use rsa::pkcs1v15::VerifyingKey;
    use rsa::pkcs8::DecodePublicKey;
    use rsa::signature::Verifier;
    use sha2::Sha256;

    let key = VerifyingKey::<Sha256>::from_public_key_pem(public_pem)
        .map_err(|_| CryptoError::KeyFormat)?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(signature_b64.as_bytes())
        .map_err(|_| CryptoError::Aead)?;
    let sig = rsa::pkcs1v15::Signature::try_from(raw.as_slice()).map_err(|_| CryptoError::Aead)?;
    Ok(key.verify(message.as_bytes(), &sig).is_ok())
}

/// SHA-256 → 小写十六进制(全仓唯一实现;`http-auth` 鉴权面与网关
/// `crypto::sha256_hex` 均为本函数的 re-export)。
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// 秘密串展示脱敏单源(PLATINUM_V1 D2 自 `shared::openai::redact_key` 上收):
/// ≤8 字符 = 前缀 + `***`;更长 = 首 4 + `...` + 尾 4。用于错误文案携带
/// 凭证片段时的不可复原掩码(401 信封官方文案即含脱敏键,契约逐字节保持)。
pub fn redact_key(key: &str) -> String {
    if key.len() <= 8 {
        format!("{}***", key)
    } else {
        let tail = &key[key.len() - 4..];
        format!("{}...{}", &key[..4], tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "aabbccdd";

    #[test]
    fn sha256_official_vectors() {
        // FIPS 180-4 官方向量
        assert!(sha256_hex(b"abc").starts_with("ba7816bf"));
        assert!(sha256_hex(b"").starts_with("e3b0c442"));
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }

    #[test]
    fn master_key_accepts_hex_base64_and_derives_rest() {
        use base64::Engine as _;
        // 32B hex 直取
        assert_eq!(master_key(&SECRET.repeat(8)), {
            let mut k = [0u8; 32];
            hex::decode_to_slice(SECRET.repeat(8), &mut k).unwrap();
            k
        });
        // 32B base64 直取(同一 32 字节)
        let raw = [7u8; 32];
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        assert_eq!(master_key(&b64), raw);
        // 其余输入 SHA-256 派生(确定性)
        assert_eq!(master_key("short"), master_key("short"));
        assert_ne!(master_key("short"), master_key("short2"));
    }

    #[test]
    fn seal_open_roundtrip_and_wire_shape() {
        let plain = "sk-upstream-key";
        let ct = seal(SECRET, "example:resource:7", plain.as_bytes()).unwrap();
        // wire 形态:nonce(12B) || ct || tag(16B) —— 存量密文兼容的硬约束
        assert_eq!(ct.len(), NONCE_LEN + plain.len() + 16);
        assert_eq!(open(SECRET, "example:resource:7", &ct).unwrap(), plain);
    }

    #[test]
    fn aad_domain_binding_and_tamper_fail_closed() {
        let ct = seal(SECRET, "example:resource:7", b"k").unwrap();
        // 换 AAD 域解密必败(渠道/API 密钥/发件池/OAuth 四域隔离)
        assert_eq!(
            open(SECRET, "example:resource:8", &ct),
            Err(CryptoError::Aead)
        );
        assert_eq!(
            open(SECRET, "example:secret:7", &ct),
            Err(CryptoError::Aead)
        );
        // 主密钥不符必败
        assert_eq!(
            open("eeeeffff", "example:resource:7", &ct),
            Err(CryptoError::Aead)
        );
        // 密文被篡改必败
        let mut tampered = ct.clone();
        tampered[13] ^= 0xFF;
        assert_eq!(
            open(SECRET, "example:resource:7", &tampered),
            Err(CryptoError::Aead)
        );
        // 短密文拒解(不长于 nonce)
        assert_eq!(
            open(SECRET, "example:resource:7", &[0u8; 5]),
            Err(CryptoError::Aead)
        );
    }

    #[test]
    fn rotate_preserves_aad_and_rejects_old_key() {
        let old = SECRET.repeat(8);
        let new = "11223344".repeat(8);
        let aad = "example:resource:7";
        let ct = seal(&old, aad, b"sk-up").unwrap();
        let rotated = rotate(&old, &new, aad, &ct).unwrap();
        assert_eq!(open(&new, aad, &rotated).unwrap(), "sk-up");
        assert_eq!(open(&old, aad, &rotated), Err(CryptoError::Aead));
        // 旋转后的密文换 AAD 必败
        assert_eq!(
            open(&new, "example:resource:8", &rotated),
            Err(CryptoError::Aead)
        );
        // 旧钥不符 → 旋转失败(绝不解出半态)
        assert!(rotate("ffffffff".repeat(8).as_str(), &new, aad, &ct).is_err());
    }

    /// 非确定性 nonce:同明文两次加密密文不同(IV 唯一性 sanity)。
    #[test]
    fn seal_is_nondeterministic() {
        let a = seal(SECRET, "a", b"same").unwrap();
        let b = seal(SECRET, "a", b"same").unwrap();
        assert_ne!(a, b);
    }

    // ─── TELLUR_V1 批次二:外部协议侧原语 ────────────────────────────────────
    // 真值取自 OpenSSL(python-cryptography)独立实现,不是本站实现自证
    // (自生成基线属门禁禁区)。测试专用 RSA 私钥仅用于钉住数学结果,
    // 非任何系统凭据;`TESTING KEY` 护甲避开密钥扫描器的 PRIVATE KEY 模式
    // (与参考实现同法,反护甲后才交给解析器)。
    const TEST_RSA_PEM: &str = "-----BEGIN TESTING KEY-----\nMIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDKn+JOkHzC6LoH\nDtXq9ACG76C/hO1l23McS8nb41bPi4hbHLveBJbIHBDGWM+cpzKoomID44XltuHy\nFralZavJGp59/ay4bIueWUD5B+Vz71dyDg/hRAY9av4S1mlsIpbUzCnKtLI2gz80\n7JGw2FMoU0BgwfEWI/xp/eoTYNuuXO9Ra6nGDxZITA5hgaw3IW1gH0A52TDVHems\n9RBx4rQPyVH/HeNVycHv9D7CQDoEtnCrSN1P6A0+W3l1JXeihqgcZCGlTwIw6Tq7\nGJgGb87kNDherzMTCgS+7G61P2cs1M/SUBWp02E5ckqZyQCMWPd+P/CdU21DgUJ5\nozFsEUCPAgMBAAECggEAM8fgIYuzFmw6/grAiCaK6/DY95iUwm7uX9DOaS8TxD44\nPnB9YiNyFPl3H/kaNUJVI9s7iRrf4PB3lVJQorv0xpPS5Qeq2AaFN5Y/kGSAMrx7\ncF4/mKW1ooRxIYdBsay1NvRlybObx2qLAI9kO/lMZwW/cfqeDbZsjvmglAswmMIa\neekA1EO7CV/oAUHvuqctiApk0+HbPpWWyNqxfgIofg7FYr8CWQAb7NWRA29rx3HE\n6CNj067NaYswiKOzuxMJz4cc3BswaRwgGEg+Gacqw9SHChpLkW4EVfAJi7qCTFWp\ns/jz9pD4oaFP7H9pScFcoTrtv4SB0UvNbsTl56M0wQKBgQD1jmSC9A26AVqFNnpx\nkFL7q5t4HIowUWsazLiZr94kgFYbUlp/kgUn2nNMTkUo4ZHURIi9o4np4OW2TxiC\nLUliaZAd4U5p6VJ2Z5nQZQZTn0zVtIuWCBXbt7nI5LJ41IKVrcdWRr85yzfVqB9D\nm/94arxtS1X5r2C7oklD2DzGZwKBgQDTPg2HlpEtHrp8vRDf2OXrczd2sz98QiRT\nwq6j/fEkAkkIy6I79hxywWlBzLDKuC7BTT/4rdsn8gZkQmqu61KY34Izh3irSkVe\ndT2BWY0e5kR10qfWVjHi5jyfJ17r6sGI7eTjlxiRiF4EehSGcZ+miLqeAHQrCX6F\nVaJe3V3LmQKBgHm/5hn/w6aL8UPHZSJVeq+JwIXnMKUQWVhqVMTuq+fRMeBODszd\nq2y9JRmaXTQN0245pMrSARlTBtJDmVVB+vaufGQ0R9q/csF+UIdA78gaXdA/uk3j\nKGNOTvFKYysBwtVP2lvuq/WNyttGhmnROPONiGtwROqNiBrANi9LUabVAoGBAL3k\nPUNSfYTC5780MlQXZW/HbeddcMdhqchF7LnskHXfPAoVC+y864vZA6aru40wDo+j\nwsrodmatMUO1VLOTRPe5jBCISlgodr1XxQdfGfXZ51bHHCsX5tZiQ8KKINEQghN2\nTtisPeCtZl6942+L+ok4xhE8tTDu4vY3KbP/aM6ZAoGBAOig0SrFdvMzSGN51ukj\n5knQatKMGASRY6gmVVnDdmtYbeBw/fO/+UQSYsrkyafODBduTv8IxKO1A2PnRzS9\n8JKAOKq0Vh1SL5/XBxsjbEJwD875aApTBW+cIe6iSl2OmVDIF52uqjJLpGpth33Q\nyMAD6VgRaW0iQY9GAvUQWAJU\n-----END TESTING KEY-----\n";
    const TEST_RSA_PUB: &str = "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAyp/iTpB8wui6Bw7V6vQA\nhu+gv4TtZdtzHEvJ2+NWz4uIWxy73gSWyBwQxljPnKcyqKJiA+OF5bbh8ha2pWWr\nyRqeff2suGyLnllA+Qflc+9Xcg4P4UQGPWr+EtZpbCKW1MwpyrSyNoM/NOyRsNhT\nKFNAYMHxFiP8af3qE2DbrlzvUWupxg8WSEwOYYGsNyFtYB9AOdkw1R3prPUQceK0\nD8lR/x3jVcnB7/Q+wkA6BLZwq0jdT+gNPlt5dSV3ooaoHGQhpU8CMOk6uxiYBm/O\n5DQ4Xq8zEwoEvuxutT9nLNTP0lAVqdNhOXJKmckAjFj3fj/wnVNtQ4FCeaMxbBFA\njwIDAQAB\n-----END PUBLIC KEY-----\n";
    /// 微信 APIv3 签名原文形状:`METHOD\nURL\ntimestamp\nnonce\nbody\n`
    /// (末尾换行属签名串本体;少一个字节即全站验签失败)。
    const SIGN_MSG: &str =
        "POST\n/v3/pay/transactions/native\n1700000000\nabcdef123456\n{\"a\":1}\n";
    const EXTERNAL_SIGNATURE: &str = "dY1eBYiHNR9gZy1UCfnhEPjAV7pS9Vywhfxqy1UQH6QiwoloICOJ1cbGaqU06gC+kqKrdzPTvXGKLZxmsQXhbS0uTgGsmPqOm3GZn9gK0gG6mIQRgt0G/usS5bPzhZeV3Fsher/hZgTVw/mz3koqQndkiaMJHlpZ2xPWUz0xx6FpuE9UZkmqhdIKsF91AHu7/MDq2VSmf31gca6et0JSLBjFfNX/57GU9yPxgCaNSgtK/UKyGmEo2HeSK1CbcC3QeXaGCyncxd/VfIrqX7l20OK6AG5ovGAEK+cBq7jGQj7tkDyWTZJXPJG5TZdjKOrQCIPVt3Z9Ee7lmcnl9BQbsw==";
    const APIV3_KEY: &str = "tellur-test-apiv3-key-32-bytes!!";
    const GCM_NONCE: &str = "123456789012";
    const GCM_AAD: &str = "transaction";
    const GCM_PLAIN: &str = "{\"out_trade_no\":\"abc\",\"trade_state\":\"SUCCESS\"}";

    fn unarmored_test_key() -> String {
        TEST_RSA_PEM.replace("TESTING KEY", "PRIVATE KEY")
    }

    #[test]
    fn rsa_sign_matches_external_openssl_vector() {
        // PKCS#1 v1.5 无随机量 ⇒ 同密钥同串必得同签名(对端可独立复算)
        assert_eq!(
            rsa_sign_sha256_base64(&unarmored_test_key(), SIGN_MSG).unwrap(),
            EXTERNAL_SIGNATURE
        );
        // 反向不变:签名串少掉末尾换行 ⇒ 另一个签名(钉死「末尾 \n 属本体」)
        let short = SIGN_MSG.strip_suffix('\n').unwrap();
        assert_ne!(
            rsa_sign_sha256_base64(&unarmored_test_key(), short).unwrap(),
            EXTERNAL_SIGNATURE
        );
        // 非 PEM 私钥 = 配置错误档,不与「签名失败」混谈
        assert_eq!(
            rsa_sign_sha256_base64("not a pem", SIGN_MSG),
            Err(CryptoError::KeyFormat)
        );
    }

    #[test]
    fn rsa_verify_accepts_oracle_signature_and_rejects_tampering() {
        assert!(
            rsa_verify_sha256_base64(TEST_RSA_PUB, SIGN_MSG, EXTERNAL_SIGNATURE).unwrap(),
            "外部 OpenSSL 签名必须被本站验签接受"
        );
        assert!(!rsa_verify_sha256_base64(TEST_RSA_PUB, "different", EXTERNAL_SIGNATURE).unwrap());
        assert_eq!(
            rsa_verify_sha256_base64("not a pem", SIGN_MSG, EXTERNAL_SIGNATURE),
            Err(CryptoError::KeyFormat)
        );
    }

    #[test]
    fn external_gcm_opens_provider_envelope_and_fails_closed_on_shape() {
        use base64::Engine as _;
        let raw = base64::engine::general_purpose::STANDARD.decode("F0sly9rxUY4cmXRL8ktW5Z0xv/vfN7T8dAVZXdLLH//fG9KaSvRMc2/m2/CY7uP1Y4IM0d6OC6qlmL/x39M=").unwrap();
        let open = |k: &[u8], n: &[u8], a: &[u8], c: &[u8]| open_external_gcm(k, n, a, c);
        let got = open(
            APIV3_KEY.as_bytes(),
            GCM_NONCE.as_bytes(),
            GCM_AAD.as_bytes(),
            &raw,
        )
        .unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), GCM_PLAIN);
        // tag 被改一字节 ⇒ 认证失败(能解即对方所发,反之即拒)
        let mut tampered = raw.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert_eq!(
            open(
                APIV3_KEY.as_bytes(),
                GCM_NONCE.as_bytes(),
                GCM_AAD.as_bytes(),
                &tampered
            ),
            Err(CryptoError::Aead)
        );
        // AAD 不符 ⇒ 同档失败(associated_data 参与认证,不是元数据)
        assert_eq!(
            open(APIV3_KEY.as_bytes(), GCM_NONCE.as_bytes(), b"other", &raw),
            Err(CryptoError::Aead)
        );
        // 密钥/nonce 长度不符 ⇒ 配置错误档(与「解密失败」分开归因)
        assert_eq!(
            open(
                &APIV3_KEY.as_bytes()[..16],
                GCM_NONCE.as_bytes(),
                GCM_AAD.as_bytes(),
                &raw
            ),
            Err(CryptoError::KeyFormat)
        );
        assert_eq!(
            open(APIV3_KEY.as_bytes(), b"short", GCM_AAD.as_bytes(), &raw),
            Err(CryptoError::KeyFormat)
        );
    }

    /// 本站自封自解同形态(W3:全仓 `Aes256Gcm` 仍只住本模块,适配器零依赖)。
    #[test]
    fn external_gcm_round_trips_with_own_seal_shape() {
        use aes_gcm::KeyInit as _;
        let k = APIV3_KEY.as_bytes();
        let cipher = Aes256Gcm::new_from_slice(k).unwrap();
        let body = cipher
            .encrypt(
                Nonce::from_slice(GCM_NONCE.as_bytes()),
                Payload {
                    msg: b"hello",
                    aad: GCM_AAD.as_bytes(),
                },
            )
            .unwrap();
        assert_eq!(
            open_external_gcm(k, GCM_NONCE.as_bytes(), GCM_AAD.as_bytes(), &body).unwrap(),
            b"hello".to_vec()
        );
    }
}
