use crate::{
    bytes::{advance_offset_for_array, checked_offset, read_byte},
    result::{Result, TransactionViewError},
    transaction_config_view::SignatureScheme,
};

pub(crate) const ED25519_SIGNATURE_BYTES: usize = 64;
pub(crate) const FALCON512_SIGNATURE_BYTES: usize = 666;
pub(crate) const FALCON512_PUBLIC_KEY_BYTES: usize = 897;
pub(crate) const FALCON512_NATIVE_ENTRY_BYTES: usize =
    FALCON512_PUBLIC_KEY_BYTES + FALCON512_SIGNATURE_BYTES;
pub(crate) const ML_DSA_44_SIGNATURE_BYTES: usize = 2420;
pub(crate) const ML_DSA_44_PUBLIC_KEY_BYTES: usize = 1312;
pub(crate) const ML_DSA_44_NATIVE_ENTRY_BYTES: usize =
    ML_DSA_44_PUBLIC_KEY_BYTES + ML_DSA_44_SIGNATURE_BYTES;

/// Metadata for accessing transaction-level signatures in a transaction view.
#[derive(Debug, Clone)]
pub(crate) struct SignatureFrame {
    /// The number of signatures in the transaction.
    pub(crate) num_signatures: u8,
    /// Offset to the first signature in the transaction packet.
    pub(crate) offset: u16,
}

impl SignatureFrame {
    /// Get the number of signatures and the offset to the first signature in
    /// the transaction packet, starting at the given `offset`.
    #[inline(always)]
    pub(crate) fn try_new(bytes: &[u8], offset: &mut usize) -> Result<Self> {
        let num_signatures = read_byte(bytes, offset)?;
        // A high bit denotes a multi-byte compact-u16 count, which cannot be
        // distinguished from the version byte of a v1 transaction here.
        if num_signatures == 0 || num_signatures & 0x80 != 0 {
            return Err(TransactionViewError::ParseError);
        }

        Self::try_new_with_scheme(bytes, offset, num_signatures, SignatureScheme::Ed25519)
    }

    #[inline]
    pub(crate) fn try_new_with_scheme(
        bytes: &[u8],
        offset: &mut usize,
        num_signatures: u8,
        scheme: SignatureScheme,
    ) -> Result<Self> {
        let signature_offset = checked_offset(*offset)?;
        let count = u16::from(num_signatures);
        match scheme {
            SignatureScheme::Ed25519 => {
                advance_offset_for_array::<[u8; ED25519_SIGNATURE_BYTES]>(bytes, offset, count)?;
            }
            SignatureScheme::Falcon512Mapped => {
                advance_offset_for_array::<[u8; FALCON512_SIGNATURE_BYTES]>(bytes, offset, count)?;
            }
            SignatureScheme::Falcon512Native => {
                advance_offset_for_array::<[u8; FALCON512_NATIVE_ENTRY_BYTES]>(
                    bytes, offset, count,
                )?;
            }
            SignatureScheme::MlDsa44Mapped => {
                advance_offset_for_array::<[u8; ML_DSA_44_SIGNATURE_BYTES]>(bytes, offset, count)?;
            }
            SignatureScheme::MlDsa44Native => {
                advance_offset_for_array::<[u8; ML_DSA_44_NATIVE_ENTRY_BYTES]>(
                    bytes, offset, count,
                )?;
            }
        }

        Ok(Self {
            num_signatures,
            offset: signature_offset,
        })
    }

    /// Return the validated range as a slice of fixed-size signatures.
    ///
    /// # Safety
    /// `bytes` must be the same buffer used to parse this frame, and `N` must
    /// match the signature width of the scheme used to parse it.
    #[inline]
    pub(crate) unsafe fn signature_bytes<'a, const N: usize>(
        &self,
        bytes: &'a [u8],
    ) -> &'a [[u8; N]] {
        // SAFETY: The parser checked the full range. Byte arrays have alignment
        // one and every bit pattern is valid.
        unsafe {
            core::slice::from_raw_parts(
                bytes.as_ptr().add(usize::from(self.offset)).cast(),
                usize::from(self.num_signatures),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use {super::*, solana_short_vec::ShortU16, solana_signature::Signature, wincode::Serialize};

    fn serialize_short_vec(vec: &Vec<Signature>) -> Vec<u8> {
        wincode::containers::Vec::<Signature, ShortU16>::serialize(vec).unwrap()
    }

    #[test]
    fn test_zero_signatures() {
        let bytes = serialize_short_vec(&vec![]);
        let mut offset = 0;
        assert!(SignatureFrame::try_new(&bytes, &mut offset).is_err());
    }

    #[test]
    fn test_one_signature() {
        let bytes = serialize_short_vec(&vec![Signature::default()]);
        let mut offset = 0;
        let frame = SignatureFrame::try_new(&bytes, &mut offset).unwrap();
        assert_eq!(frame.num_signatures, 1);
        assert_eq!(frame.offset, 1);
        assert_eq!(offset, 1 + ED25519_SIGNATURE_BYTES);
    }

    #[test]
    fn test_signatures_above_packet_policy_limit() {
        let signatures = vec![Signature::default(); 13];
        let bytes = serialize_short_vec(&signatures);
        let mut offset = 0;
        let frame = SignatureFrame::try_new(&bytes, &mut offset).unwrap();
        assert_eq!(frame.num_signatures, 13);
        assert_eq!(frame.offset, 1);
        assert_eq!(offset, 1 + 13 * ED25519_SIGNATURE_BYTES);
    }

    #[test]
    fn test_non_zero_offset() {
        let mut bytes = serialize_short_vec(&vec![Signature::default()]);
        bytes.insert(0, 0); // Insert a byte at the beginning of the packet.
        let mut offset = 1; // Start at the second byte.
        let frame = SignatureFrame::try_new(&bytes, &mut offset).unwrap();
        assert_eq!(frame.num_signatures, 1);
        assert_eq!(frame.offset, 2);
        assert_eq!(offset, 2 + ED25519_SIGNATURE_BYTES);
    }

    #[test]
    fn test_multibyte_signature_count() {
        let signatures = vec![Signature::default(); 128];
        let bytes = serialize_short_vec(&signatures);
        let mut offset = 0;
        assert!(SignatureFrame::try_new(&bytes, &mut offset).is_err());
    }

    #[test]
    fn test_u16_max_signatures() {
        let signatures = vec![Signature::default(); u16::MAX as usize];
        let bytes = serialize_short_vec(&signatures);
        let mut offset = 0;
        assert!(SignatureFrame::try_new(&bytes, &mut offset).is_err());
    }
}
