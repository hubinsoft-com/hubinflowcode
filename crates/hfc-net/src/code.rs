// 기기 등록용 연결 코드: 서버 지문 앞 80비트 + 일회용 비밀 40비트를 24자로 적는다
use aws_lc_rs::rand::SecureRandom;

use crate::identity::Fingerprint;

/// 헷갈리는 글자(I, L, O, U)를 뺀 32자
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CHARS: usize = 24;

#[derive(Clone, PartialEq, Eq)]
pub struct PairCode {
    /// 비밀을 보내기 전에 상대가 맞는 서버인지 확인하는 데 쓴다
    pub server: [u8; 10],
    pub secret: [u8; 5],
}

impl PairCode {
    pub fn new(server: &Fingerprint) -> PairCode {
        let mut secret = [0u8; 5];
        aws_lc_rs::rand::SystemRandom::new().fill(&mut secret).expect("system random");
        PairCode { server: server.0[..10].try_into().unwrap(), secret }
    }
}

impl std::fmt::Display for PairCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut b = [0u8; 16];
        b[1..11].copy_from_slice(&self.server);
        b[11..].copy_from_slice(&self.secret);
        let n = u128::from_be_bytes(b);
        for i in 0..CHARS {
            if i > 0 && i % 4 == 0 {
                f.write_str("-")?;
            }
            let v = (n >> (5 * (CHARS - 1 - i))) & 31;
            write!(f, "{}", ALPHABET[v as usize] as char)?;
        }
        Ok(())
    }
}

impl std::str::FromStr for PairCode {
    type Err = String;
    /// 대소문자·하이픈·공백은 무시하고, O는 0, I·L은 1로 읽는다.
    fn from_str(s: &str) -> Result<Self, String> {
        let mut n = 0u128;
        let mut count = 0;
        for c in s.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let v = ALPHABET.iter().position(|a| *a as char == c).ok_or_else(|| format!("연결 코드에 쓸 수 없는 글자입니다: {c}"))?;
            count += 1;
            if count > CHARS {
                break;
            }
            n = (n << 5) | v as u128;
        }
        if count != CHARS {
            return Err(format!("연결 코드는 {CHARS}자입니다"));
        }
        let b = n.to_be_bytes();
        Ok(PairCode { server: b[1..11].try_into().unwrap(), secret: b[11..].try_into().unwrap() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_lenient_input() {
        let c = PairCode::new(&Fingerprint([0xA7; 32]));
        let s = c.to_string();
        assert_eq!(s.len(), CHARS + 5);
        assert!(s.parse::<PairCode>().unwrap() == c);
        assert!(s.to_lowercase().replace('-', " ").parse::<PairCode>().unwrap() == c);
        assert!("0000-0000-0000-0000-0000-000O".parse::<PairCode>().unwrap() == "0".repeat(24).parse().unwrap());
        for bad in ["", "ABC", &format!("{s}0"), &s.replace(&s[..1], "!")] {
            assert!(bad.parse::<PairCode>().is_err(), "{bad}");
        }
    }
}
