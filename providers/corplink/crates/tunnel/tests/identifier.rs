//! 独立解密首个握手包，防止两端都使用错误标识时对称测试仍然通过。
use blake2::{Blake2s256, Digest};
use boringtun::{noise::{Tunn, TunnResult}, x25519::{PublicKey, StaticSecret}};
use hmac::{Mac, SimpleHmac};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};

fn hash(a: &[u8], b: &[u8]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    h.update(a);
    h.update(b);
    h.finalize().into()
}

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut h = SimpleHmac::<Blake2s256>::new_from_slice(key).unwrap();
    h.update(data);
    h.finalize().into_bytes().into()
}

#[test]
fn handshake_uses_the_expected_protocol_identifier() {
    let client = StaticSecret::from([1; 32]);
    let gateway = StaticSecret::from([2; 32]);
    let client_public = PublicKey::from(&client);
    let gateway_public = PublicKey::from(&gateway);
    let mut tunnel = Tunn::new(client, gateway_public, None, None, 1, None);
    let mut buf = [0; 2048];
    let TunnResult::WriteToNetwork(init) = tunnel.format_handshake_initiation(&mut buf, false) else {
        panic!("未生成握手包");
    };
    let ephemeral = PublicKey::from(<[u8; 32]>::try_from(&init[8..40]).unwrap());
    let chain = hash(b"Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s", b"");
    let next = hmac(&hmac(&chain, ephemeral.as_bytes()), &[1]);
    let temp = hmac(&next, gateway.diffie_hellman(&ephemeral).as_bytes());
    let mut input = hmac(&temp, &[1]).to_vec();
    input.push(2);
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &hmac(&temp, &input)).unwrap());

    for (identifier, corplink) in [
        (b"CorpLink v1 vpn@feilian-----------".as_slice(), true),
        (b"WireGuard v1 zx2c4 Jason@zx2c4.com".as_slice(), false),
    ] {
        let aad = hash(&hash(&hash(&chain, identifier), gateway_public.as_bytes()), ephemeral.as_bytes());
        let mut encrypted = init[40..88].to_vec();
        let result = key.open_in_place(Nonce::assume_unique_for_key([0; 12]), Aad::from(aad), &mut encrypted);
        if corplink == cfg!(feature = "corplink") {
            assert_eq!(result.unwrap(), client_public.as_bytes());
        } else {
            assert!(result.is_err(), "错误协议标识不应解密成功");
        }
    }
}
