//! The syntax of a Kubernetes quantity (`resource.ParseQuantity`):
//!
//! ```text
//! <quantity>        ::= <signedNumber><suffix>
//! <signedNumber>    ::= <number> | <sign><number>
//! <sign>            ::= "+" | "-"
//! <number>          ::= <digits> | <digits>.<digits> | <digits>. | .<digits>
//! <suffix>          ::= <binarySI> | <decimalExponent> | <decimalSI>
//! <binarySI>        ::= Ki | Mi | Gi | Ti | Pi | Ei
//! <decimalSI>       ::= n | u | m | "" | k | M | G | T | P | E
//! <decimalExponent> ::= "e" <signedNumber> | "E" <signedNumber>
//! ```
//!
//! An exponent is an integer in practice; that is what is accepted here.

/// Whether `s` parses as a Kubernetes quantity.
pub(crate) fn is_quantity(s: &str) -> bool {
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    let end = unsigned.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(unsigned.len());
    let (number, suffix) = unsigned.split_at(end);
    let number_ok = match number.split_once('.') {
        Some((whole, fraction)) => !(whole.is_empty() && fraction.is_empty()) && !fraction.contains('.'),
        None => !number.is_empty(),
    };
    number_ok && is_suffix(suffix)
}

fn is_suffix(suffix: &str) -> bool {
    match suffix {
        "" | "n" | "u" | "m" | "k" | "M" | "G" | "T" | "P" | "E" | "Ki" | "Mi" | "Gi" | "Ti" | "Pi" | "Ei" => true,
        _ => match suffix.strip_prefix(['e', 'E']) {
            Some(exponent) => {
                let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            }
            None => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::is_quantity;

    #[test]
    fn accepts_kubernetes_quantities() {
        for q in ["1", "0.5", "-1", "+2", "1.", ".5", "100m", "128Mi", "1Gi", "2e3", "1E-2", "0.0000001", "5n", "3u"] {
            assert!(is_quantity(q), "{q}");
        }
    }

    #[test]
    fn rejects_other_strings() {
        for q in ["", ".", "-", "1.2.3", "1mi", "1KB", "e3", "1e", "1e1.5", "abc", "1 Gi", "0x10", "1_000"] {
            assert!(!is_quantity(q), "{q}");
        }
    }
}
