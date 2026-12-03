use {
    crate::{
        address_table_lookup_frame::AddressTableLookupIterator,
        instructions_frame::InstructionsIterator,
        message_frame::MessageFrame,
        message_view::MessageViewRef,
        result::Result,
        sanitize::sanitize,
        signature_frame::{
            ED25519_SIGNATURE_BYTES, FALCON512_NATIVE_ENTRY_BYTES, FALCON512_PUBLIC_KEY_BYTES,
            FALCON512_SIGNATURE_BYTES, ML_DSA_44_NATIVE_ENTRY_BYTES, ML_DSA_44_PUBLIC_KEY_BYTES,
            ML_DSA_44_SIGNATURE_BYTES,
        },
        transaction_config_view::{SignatureScheme, TransactionConfigView},
        transaction_frame::TransactionFrame,
        transaction_version::TransactionVersion,
    },
    core::fmt::{Debug, Formatter},
    solana_hash::Hash,
    solana_pubkey::Pubkey,
    solana_signature::Signature as SdkSignature,
    solana_svm_transaction::{
        instruction::SVMInstruction, message_address_table_lookup::SVMMessageAddressTableLookup,
        svm_message::SVMStaticMessage, svm_transaction::SVMStaticTransaction,
    },
};

// alias for convenience
pub type UnsanitizedTransactionView<D> = TransactionView<false, D>;
/// A structurally sanitized transaction view.
///
/// For Falcon-512 and ML-DSA-44, use [`TransactionView::signatures_view`].
/// The SDK signature accessors on [`SVMStaticTransaction`] panic for these schemes.
pub type SanitizedTransactionView<D> = TransactionView<true, D>;

/// The signatures of a transaction, grouped by their shared scheme.
#[derive(Clone, Copy, Debug)]
pub enum SignaturesView<'a> {
    Ed25519(Ed25519Signatures<'a>),
    Falcon512Mapped(Falcon512MappedSignatures<'a>),
    Falcon512Native(Falcon512NativeSignatures<'a>),
    MlDsa44Mapped(MlDsa44MappedSignatures<'a>),
    MlDsa44Native(MlDsa44NativeSignatures<'a>),
}

/// A borrowed view of the transaction's Ed25519 signatures.
#[derive(Clone, Copy, Debug)]
pub struct Ed25519Signatures<'a> {
    signatures: &'a [[u8; ED25519_SIGNATURE_BYTES]],
}

impl<'a> Ed25519Signatures<'a> {
    /// Return the signature at a zero-based index in wire order.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&'a [u8; ED25519_SIGNATURE_BYTES]> {
        self.signatures.get(index)
    }

    /// Iterate over signatures in wire order.
    #[inline]
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = &'a [u8; ED25519_SIGNATURE_BYTES]> + use<'a> {
        self.signatures.iter()
    }
}

/// A borrowed view of the transaction's padded Falcon-512 signatures.
#[derive(Clone, Copy, Debug)]
pub struct Falcon512MappedSignatures<'a> {
    signatures: &'a [[u8; FALCON512_SIGNATURE_BYTES]],
}

impl<'a> Falcon512MappedSignatures<'a> {
    /// Return the signature at a zero-based index in wire order.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&'a [u8; FALCON512_SIGNATURE_BYTES]> {
        self.signatures.get(index)
    }

    /// Iterate over signatures in wire order.
    #[inline]
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = &'a [u8; FALCON512_SIGNATURE_BYTES]> + use<'a> {
        self.signatures.iter()
    }
}

/// The Falcon-512 public key and padded signature for one signer.
#[derive(Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Falcon512Pair {
    pub public_key: [u8; FALCON512_PUBLIC_KEY_BYTES],
    pub signature: [u8; FALCON512_SIGNATURE_BYTES],
}

/// A borrowed view of the transaction's inline Falcon-512 signer entries.
#[derive(Clone, Copy, Debug)]
pub struct Falcon512NativeSignatures<'a> {
    entries: &'a [Falcon512Pair],
}

impl<'a> Falcon512NativeSignatures<'a> {
    #[inline]
    fn from_bytes(bytes: &'a [[u8; FALCON512_NATIVE_ENTRY_BYTES]]) -> Self {
        const _: () =
            assert!(core::mem::size_of::<Falcon512Pair>() == FALCON512_NATIVE_ENTRY_BYTES);
        const _: () = assert!(core::mem::align_of::<Falcon512Pair>() == 1);

        // SAFETY: Falcon512Pair has two inline byte arrays in wire order with
        // no padding or additional validity requirements.
        let entries = unsafe { core::slice::from_raw_parts(bytes.as_ptr().cast(), bytes.len()) };
        Self { entries }
    }

    /// Return the signer entry at a zero-based index in wire order.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&'a Falcon512Pair> {
        self.entries.get(index)
    }

    /// Iterate over signer entries in wire order.
    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a Falcon512Pair> + use<'a> {
        self.entries.iter()
    }
}

/// A borrowed view of the transaction's mapped ML-DSA-44 signatures.
#[derive(Clone, Copy, Debug)]
pub struct MlDsa44MappedSignatures<'a> {
    signatures: &'a [[u8; ML_DSA_44_SIGNATURE_BYTES]],
}

impl<'a> MlDsa44MappedSignatures<'a> {
    /// Return the signature at a zero-based index in wire order.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&'a [u8; ML_DSA_44_SIGNATURE_BYTES]> {
        self.signatures.get(index)
    }

    /// Iterate over signatures in wire order.
    #[inline]
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = &'a [u8; ML_DSA_44_SIGNATURE_BYTES]> + use<'a> {
        self.signatures.iter()
    }
}

/// The ML-DSA-44 public key and signature for one signer.
#[derive(Debug, PartialEq, Eq)]
#[repr(C)]
pub struct MlDsa44Pair {
    pub public_key: [u8; ML_DSA_44_PUBLIC_KEY_BYTES],
    pub signature: [u8; ML_DSA_44_SIGNATURE_BYTES],
}

/// A borrowed view of the transaction's inline ML-DSA-44 signer entries.
#[derive(Clone, Copy, Debug)]
pub struct MlDsa44NativeSignatures<'a> {
    entries: &'a [MlDsa44Pair],
}

impl<'a> MlDsa44NativeSignatures<'a> {
    #[inline]
    fn from_bytes(bytes: &'a [[u8; ML_DSA_44_NATIVE_ENTRY_BYTES]]) -> Self {
        const _: () = assert!(core::mem::size_of::<MlDsa44Pair>() == ML_DSA_44_NATIVE_ENTRY_BYTES);
        const _: () = assert!(core::mem::align_of::<MlDsa44Pair>() == 1);

        // SAFETY: MlDsa44Pair has two inline byte arrays in wire order with
        // no padding or additional validity requirements.
        let entries = unsafe { core::slice::from_raw_parts(bytes.as_ptr().cast(), bytes.len()) };
        Self { entries }
    }

    /// Return the signer entry at a zero-based index in wire order.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&'a MlDsa44Pair> {
        self.entries.get(index)
    }

    /// Iterate over signer entries in wire order.
    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a MlDsa44Pair> + use<'a> {
        self.entries.iter()
    }
}

/// A view into a serialized transaction.
///
/// This struct provides access to the transaction data without
/// deserializing it. This is done by parsing and caching metadata
/// about the layout of the serialized transaction.
/// The owned `data` is abstracted through the `AsRef<[u8]>` trait,
/// so that different containers for the serialized transaction can be used.
#[derive(Clone)]
pub struct TransactionView<const SANITIZED: bool, D: AsRef<[u8]>> {
    data: D,
    frame: TransactionFrame,
}

impl<D: AsRef<[u8]>> TransactionView<false, D> {
    /// Creates a new `TransactionView` without running sanitization checks.
    pub fn try_new_unsanitized(data: D) -> Result<Self> {
        let frame = TransactionFrame::try_new(data.as_ref())?;
        Ok(Self { data, frame })
    }

    /// Creates a new `TransactionView` without running sanitization checks,
    /// parsing a single transaction from the front of `data`.
    ///
    /// Unlike [`Self::try_new_unsanitized`], `data` may contain trailing
    /// bytes after the serialized transaction. Returns the view and the
    /// number of bytes the transaction occupies, i.e. the offset at which
    /// the next item in the buffer begins. The view only exposes the
    /// serialized transaction: trailing bytes are not part of
    /// [`Self::data`].
    pub fn try_new_unsanitized_from_prefix(data: D) -> Result<(Self, usize)> {
        let frame = TransactionFrame::try_new_from_prefix(data.as_ref())?;
        let consumed_len = usize::from(frame.data_len);
        Ok((Self { data, frame }, consumed_len))
    }

    /// Sanitizes the transaction view, returning a sanitized view on success.
    /// V1 policy limits are enforced by the caller.
    pub fn sanitize(self) -> Result<SanitizedTransactionView<D>> {
        sanitize(&self)?;
        Ok(SanitizedTransactionView {
            data: self.data,
            frame: self.frame,
        })
    }
}

impl<D: AsRef<[u8]>> TransactionView<true, D> {
    /// Creates a new `TransactionView`, running sanitization checks.
    pub fn try_new_sanitized(data: D) -> Result<Self> {
        let unsanitized_view = TransactionView::try_new_unsanitized(data)?;
        unsanitized_view.sanitize()
    }

    /// Creates a new `TransactionView`, running sanitization checks,
    /// parsing a single transaction from the front of `data`.
    ///
    /// Unlike [`Self::try_new_sanitized`], `data` may contain trailing bytes
    /// after the serialized transaction. See
    /// [`TransactionView::try_new_unsanitized_from_prefix`].
    pub fn try_new_sanitized_from_prefix(data: D) -> Result<(Self, usize)> {
        let (unsanitized_view, consumed_len) =
            TransactionView::try_new_unsanitized_from_prefix(data)?;
        Ok((unsanitized_view.sanitize()?, consumed_len))
    }
}

impl<const SANITIZED: bool, D: AsRef<[u8]>> TransactionView<SANITIZED, D> {
    /// Return a view of the message of the transaction.
    #[inline]
    pub(crate) fn message(&self) -> MessageViewRef<'_, SANITIZED> {
        MessageViewRef::from_transaction_view(self)
    }

    /// Return the number of signatures in the transaction.
    #[inline]
    pub fn num_signatures(&self) -> u8 {
        self.frame.signature.num_signatures
    }

    /// Return the version of the transaction.
    #[inline]
    pub fn version(&self) -> TransactionVersion {
        self.frame.message.version()
    }

    /// Return the number of required signatures in the transaction.
    #[inline]
    pub fn num_required_signatures(&self) -> u8 {
        self.frame.message.num_required_signatures()
    }

    /// Return the number of readonly signed static accounts in the transaction.
    #[inline]
    pub fn num_readonly_signed_static_accounts(&self) -> u8 {
        self.frame.message.num_readonly_signed_static_accounts()
    }

    /// Return the number of readonly unsigned static accounts in the transaction.
    #[inline]
    pub fn num_readonly_unsigned_static_accounts(&self) -> u8 {
        self.frame.message.num_readonly_unsigned_static_accounts()
    }

    /// Return the number of static account keys in the transaction.
    #[inline]
    pub fn num_static_account_keys(&self) -> u8 {
        self.frame.message.num_static_account_keys()
    }

    /// Return the number of instructions in the transaction.
    #[inline]
    pub fn num_instructions(&self) -> u16 {
        self.frame.message.num_instructions()
    }

    /// Return the number of address table lookups in the transaction.
    #[inline]
    pub fn num_address_table_lookups(&self) -> u8 {
        self.frame.message.num_address_table_lookups()
    }

    /// Return the number of writable lookup accounts in the transaction.
    #[inline]
    pub fn total_writable_lookup_accounts(&self) -> u16 {
        self.frame.message.total_writable_lookup_accounts()
    }

    /// Return the number of readonly lookup accounts in the transaction.
    #[inline]
    pub fn total_readonly_lookup_accounts(&self) -> u16 {
        self.frame.message.total_readonly_lookup_accounts()
    }

    /// Return the transaction's signatures and their shared scheme.
    #[inline]
    pub fn signatures_view(&self) -> SignaturesView<'_> {
        let frame = &self.frame.signature;
        let bytes = self.data.as_ref();
        // SAFETY: The frame was parsed from these bytes using this scheme.
        unsafe {
            match self.signature_scheme() {
                SignatureScheme::Ed25519 => SignaturesView::Ed25519(Ed25519Signatures {
                    signatures: frame.signature_bytes(bytes),
                }),
                SignatureScheme::Falcon512Mapped => {
                    SignaturesView::Falcon512Mapped(Falcon512MappedSignatures {
                        signatures: frame.signature_bytes(bytes),
                    })
                }
                SignatureScheme::Falcon512Native => SignaturesView::Falcon512Native(
                    Falcon512NativeSignatures::from_bytes(frame.signature_bytes(bytes)),
                ),
                SignatureScheme::MlDsa44Mapped => {
                    SignaturesView::MlDsa44Mapped(MlDsa44MappedSignatures {
                        signatures: frame.signature_bytes(bytes),
                    })
                }
                SignatureScheme::MlDsa44Native => SignaturesView::MlDsa44Native(
                    MlDsa44NativeSignatures::from_bytes(frame.signature_bytes(bytes)),
                ),
            }
        }
    }

    #[inline]
    fn signature_scheme(&self) -> SignatureScheme {
        self.frame
            .message
            .transaction_config_frame()
            .signature_scheme
    }

    /// Return the slice of static account keys in the transaction.
    #[inline]
    pub fn static_account_keys(&self) -> &[Pubkey] {
        self.message().static_account_keys()
    }

    /// Return the recent blockhash in the transaction.
    #[inline]
    pub fn recent_blockhash(&self) -> &Hash {
        self.message().recent_blockhash()
    }

    /// Return an iterator over the instructions in the transaction.
    #[inline]
    pub fn instructions_iter(&self) -> InstructionsIterator<'_> {
        self.message().instructions_iter()
    }

    /// Return an iterator over the address table lookups in the transaction.
    #[inline]
    pub fn address_table_lookup_iter(&self) -> AddressTableLookupIterator<'_> {
        self.message().address_table_lookup_iter()
    }

    /// Return Some(TransactionConfigView) for V1, None for legacy/V0
    #[inline]
    pub fn transaction_config(&self) -> Option<TransactionConfigView<'_>> {
        self.message().transaction_config()
    }

    /// Return the full serialized transaction data.
    /// If the view was created with trailing bytes allowed, the returned
    /// slice ends where the serialized transaction ends and does not include
    /// the trailing bytes; the underlying buffer remains available through
    /// [`Self::inner_data`].
    #[inline]
    pub fn data(&self) -> &[u8] {
        let data_length: usize = self.frame.data_len.into();
        &self.data.as_ref()[..data_length]
    }

    /// Return the serialized **message** data.
    /// This does not include the signatures.
    #[inline]
    pub fn message_data(&self) -> &[u8] {
        self.message().data()
    }

    #[inline]
    pub fn inner_data(&self) -> &D {
        &self.data
    }

    #[inline]
    pub fn into_inner_data(self) -> D {
        self.data
    }

    /// Return the framing data of the message.
    #[inline]
    pub(crate) fn message_frame(&self) -> &MessageFrame {
        &self.frame.message
    }
}

impl<const SANITIZED: bool, D: AsRef<[u8]> + AsMut<[u8]>> TransactionView<SANITIZED, D> {
    /// Replaces the recent_blockhash with provided hash.
    /// This means signatures attached will no longer be valid.
    pub fn set_recent_blockhash(&mut self, recent_blockhash: &Hash) {
        let offset = usize::from(self.frame.message.recent_blockhash_offset());
        self.data.as_mut()[offset..][..core::mem::size_of::<Hash>()]
            .copy_from_slice(recent_blockhash.as_ref());
    }
}

// Implementation that relies on sanitization checks having been run.
impl<D: AsRef<[u8]>> TransactionView<true, D> {
    /// Return an iterator over the instructions paired with their program ids.
    pub fn program_instructions_iter(
        &self,
    ) -> impl Iterator<Item = (&Pubkey, SVMInstruction<'_>)> + Clone {
        self.message().program_instructions_iter()
    }

    /// Return the number of writable unsigned static accounts.
    #[inline]
    pub(crate) fn num_writable_unsigned_static_accounts(&self) -> u8 {
        self.message().num_writable_unsigned_static_accounts()
    }

    /// Return the number of writable unsigned static accounts.
    #[inline]
    pub(crate) fn num_writable_signed_static_accounts(&self) -> u8 {
        self.message().num_writable_signed_static_accounts()
    }

    /// Return the total number of accounts in the transactions.
    #[inline]
    pub fn total_num_accounts(&self) -> u16 {
        self.message().total_num_accounts()
    }

    /// Return the number of requested writable keys.
    #[inline]
    pub fn num_requested_write_locks(&self) -> u64 {
        self.message().num_requested_write_locks()
    }
}

// Manual implementation of `Debug` - avoids bound on `D`.
// Prints nicely formatted struct-ish fields even for the iterator fields.
impl<const SANITIZED: bool, D: AsRef<[u8]>> Debug for TransactionView<SANITIZED, D> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TransactionView")
            .field("frame", &self.frame)
            .field("signatures", &self.signatures_view())
            .field("static_account_keys", &self.static_account_keys())
            .field("recent_blockhash", &self.recent_blockhash())
            .field("instructions", &self.instructions_iter())
            .field("address_table_lookups", &self.address_table_lookup_iter())
            .finish()
    }
}

impl<D: AsRef<[u8]>> SVMStaticMessage for TransactionView<true, D> {
    fn version(&self) -> solana_transaction::versioned::TransactionVersion {
        self.version().into()
    }

    fn num_transaction_signatures(&self) -> u64 {
        self.num_required_signatures() as u64
    }

    fn num_write_locks(&self) -> u64 {
        self.num_requested_write_locks()
    }

    fn num_readonly_signed_static_accounts(&self) -> u8 {
        self.num_readonly_signed_static_accounts()
    }

    fn num_readonly_unsigned_static_accounts(&self) -> u8 {
        self.num_readonly_unsigned_static_accounts()
    }

    fn recent_blockhash(&self) -> &Hash {
        self.recent_blockhash()
    }

    fn num_instructions(&self) -> usize {
        self.num_instructions() as usize
    }

    fn instructions_iter(&self) -> impl Iterator<Item = SVMInstruction<'_>> {
        self.instructions_iter()
    }

    fn program_instructions_iter(
        &self,
    ) -> impl Iterator<Item = (&Pubkey, SVMInstruction<'_>)> + Clone {
        self.program_instructions_iter()
    }

    fn static_account_keys(&self) -> &[Pubkey] {
        self.static_account_keys()
    }

    fn fee_payer(&self) -> &Pubkey {
        &self.static_account_keys()[0]
    }

    fn num_lookup_tables(&self) -> usize {
        self.num_address_table_lookups() as usize
    }

    fn message_address_table_lookups(
        &self,
    ) -> impl Iterator<Item = SVMMessageAddressTableLookup<'_>> {
        self.address_table_lookup_iter()
    }

    fn is_signer(&self, index: usize) -> bool {
        index < usize::from(self.num_required_signatures())
    }

    fn is_invoked(&self, key_index: usize) -> bool {
        let Ok(index) = u8::try_from(key_index) else {
            return false;
        };
        self.instructions_iter()
            .any(|ix| ix.program_id_index == index)
    }
}

impl<D: AsRef<[u8]>> SVMStaticTransaction for TransactionView<true, D> {
    fn signature(&self) -> &SdkSignature {
        &self.signatures()[0]
    }

    fn signatures(&self) -> &[SdkSignature] {
        const _: () = assert!(core::mem::size_of::<SdkSignature>() == ED25519_SIGNATURE_BYTES);
        const _: () = assert!(core::mem::align_of::<SdkSignature>() == 1);

        let signatures = match self.signatures_view() {
            SignaturesView::Ed25519(view) => view.signatures,
            SignaturesView::Falcon512Mapped(_)
            | SignaturesView::Falcon512Native(_)
            | SignaturesView::MlDsa44Mapped(_)
            | SignaturesView::MlDsa44Native(_) => {
                todo!("expose scheme-aware signature views through SVMStaticTransaction")
            }
        };
        // SAFETY: SdkSignature is a transparent wrapper around the byte array
        // with the same layout and no additional validity requirements.
        unsafe { core::slice::from_raw_parts(signatures.as_ptr().cast(), signatures.len()) }
    }
}

impl<D: AsRef<[u8]>> SVMStaticMessage for &TransactionView<true, D> {
    fn version(&self) -> solana_transaction::versioned::TransactionVersion {
        <TransactionView<true, D> as SVMStaticMessage>::version(self)
    }

    fn num_transaction_signatures(&self) -> u64 {
        <TransactionView<true, D> as SVMStaticMessage>::num_transaction_signatures(self)
    }

    fn num_write_locks(&self) -> u64 {
        <TransactionView<true, D> as SVMStaticMessage>::num_write_locks(self)
    }

    fn num_readonly_signed_static_accounts(&self) -> u8 {
        <TransactionView<true, D> as SVMStaticMessage>::num_readonly_signed_static_accounts(self)
    }

    fn num_readonly_unsigned_static_accounts(&self) -> u8 {
        <TransactionView<true, D> as SVMStaticMessage>::num_readonly_unsigned_static_accounts(self)
    }

    fn recent_blockhash(&self) -> &Hash {
        <TransactionView<true, D> as SVMStaticMessage>::recent_blockhash(self)
    }

    fn num_instructions(&self) -> usize {
        <TransactionView<true, D> as SVMStaticMessage>::num_instructions(self)
    }

    fn instructions_iter(&self) -> impl Iterator<Item = SVMInstruction<'_>> {
        <TransactionView<true, D> as SVMStaticMessage>::instructions_iter(self)
    }

    fn program_instructions_iter(
        &self,
    ) -> impl Iterator<Item = (&Pubkey, SVMInstruction<'_>)> + Clone {
        <TransactionView<true, D> as SVMStaticMessage>::program_instructions_iter(self)
    }

    fn static_account_keys(&self) -> &[Pubkey] {
        <TransactionView<true, D> as SVMStaticMessage>::static_account_keys(self)
    }

    fn fee_payer(&self) -> &Pubkey {
        <TransactionView<true, D> as SVMStaticMessage>::fee_payer(self)
    }

    fn num_lookup_tables(&self) -> usize {
        <TransactionView<true, D> as SVMStaticMessage>::num_lookup_tables(self)
    }

    fn message_address_table_lookups(
        &self,
    ) -> impl Iterator<Item = SVMMessageAddressTableLookup<'_>> {
        <TransactionView<true, D> as SVMStaticMessage>::message_address_table_lookups(self)
    }

    fn is_signer(&self, index: usize) -> bool {
        <TransactionView<true, D> as SVMStaticMessage>::is_signer(self, index)
    }

    fn is_invoked(&self, key_index: usize) -> bool {
        <TransactionView<true, D> as SVMStaticMessage>::is_invoked(self, key_index)
    }
}

impl<D: AsRef<[u8]>> SVMStaticTransaction for &TransactionView<true, D> {
    fn signature(&self) -> &SdkSignature {
        <TransactionView<true, D> as SVMStaticTransaction>::signature(self)
    }

    fn signatures(&self) -> &[SdkSignature] {
        <TransactionView<true, D> as SVMStaticTransaction>::signatures(self)
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        solana_message::{
            Message, MessageHeader, VersionedMessage, compiled_instruction::CompiledInstruction, v1,
        },
        solana_pubkey::Pubkey,
        solana_system_interface::instruction as system_instruction,
        solana_transaction::versioned::VersionedTransaction,
    };

    fn verify_transaction_view_frame(tx: &VersionedTransaction) {
        let bytes = wincode::serialize(tx).unwrap();
        let view = TransactionView::try_new_unsanitized(bytes.as_slice()).unwrap();

        assert_eq!(view.num_signatures(), tx.signatures.len() as u8);

        assert_eq!(
            view.num_required_signatures(),
            tx.message.header().num_required_signatures
        );
        assert_eq!(
            view.num_readonly_signed_static_accounts(),
            tx.message.header().num_readonly_signed_accounts
        );
        assert_eq!(
            view.num_readonly_unsigned_static_accounts(),
            tx.message.header().num_readonly_unsigned_accounts
        );

        assert_eq!(
            view.num_static_account_keys(),
            tx.message.static_account_keys().len() as u8
        );
        assert_eq!(
            view.num_instructions(),
            tx.message.instructions().len() as u16
        );
        assert_eq!(
            view.num_address_table_lookups(),
            tx.message
                .address_table_lookups()
                .map(|x| x.len() as u8)
                .unwrap_or(0)
        );

        assert!(view.transaction_config().is_none());
    }

    fn multiple_transfers() -> VersionedTransaction {
        let payer = Pubkey::new_unique();
        VersionedTransaction {
            signatures: vec![SdkSignature::default()], // 1 signature to be valid.
            message: VersionedMessage::Legacy(Message::new(
                &[
                    system_instruction::transfer(&payer, &Pubkey::new_unique(), 1),
                    system_instruction::transfer(&payer, &Pubkey::new_unique(), 1),
                ],
                Some(&payer),
            )),
        }
    }

    #[test]
    fn test_multiple_transfers() {
        verify_transaction_view_frame(&multiple_transfers());
    }

    fn simple_v1_transaction() -> VersionedTransaction {
        let payer = Pubkey::new_unique();
        let program = Pubkey::new_unique();

        VersionedTransaction {
            signatures: vec![SdkSignature::default()],
            message: VersionedMessage::V1(v1::Message {
                header: MessageHeader {
                    num_required_signatures: 1,
                    num_readonly_signed_accounts: 0,
                    num_readonly_unsigned_accounts: 0,
                },
                config: v1::TransactionConfig {
                    priority_fee: Some(111),
                    compute_unit_limit: Some(222),
                    loaded_accounts_data_size_limit: Some(333),
                    heap_size: Some(1024),
                },
                lifetime_specifier: Hash::default(),
                account_keys: vec![payer, program],
                instructions: vec![CompiledInstruction {
                    program_id_index: 1,
                    accounts: vec![0],
                    data: vec![1, 2, 3, 4],
                }],
            }),
        }
    }

    #[test]
    fn test_v1_transaction_config_present() {
        let tx = simple_v1_transaction();
        let bytes = wincode::serialize(&tx).unwrap();
        let view = TransactionView::try_new_unsanitized(bytes.as_slice()).unwrap();

        assert!(matches!(view.version(), TransactionVersion::V1));

        let config = view.transaction_config().expect("v1 should have config");
        assert_eq!(config.priority_fee_lamports().unwrap(), 111);
        assert_eq!(config.compute_unit_limit().unwrap(), 222);
        assert_eq!(config.loaded_accounts_data_size_limit().unwrap(), 333);
        assert_eq!(config.requested_heap_size().unwrap(), 1024);
    }

    #[test]
    fn test_v1_message_data_excludes_signatures() {
        let tx = simple_v1_transaction();
        let bytes = wincode::serialize(&tx).unwrap();
        let view = TransactionView::try_new_unsanitized(bytes.as_slice()).unwrap();

        let message_data = view.message_data();

        // For v1, message_data should stop before the signatures region.
        assert!(message_data.len() < bytes.len());

        let full_message = &bytes[usize::from(view.frame.message.message_range().0)
            ..usize::from(view.frame.signature.offset)];
        assert_eq!(message_data, full_message);
    }

    #[test]
    fn test_v1_signatures_accessible() {
        let tx = simple_v1_transaction();
        let bytes = wincode::serialize(&tx).unwrap();
        let view = TransactionView::try_new_unsanitized(bytes.as_slice()).unwrap();

        match view.signatures_view() {
            SignaturesView::Ed25519(signatures) => {
                assert!(
                    signatures
                        .iter()
                        .eq(tx.signatures.iter().map(SdkSignature::as_array))
                );
                assert_eq!(signatures.get(0), Some(tx.signatures[0].as_array()));
                assert_eq!(signatures.get(1), None);
            }
            SignaturesView::Falcon512Mapped(_)
            | SignaturesView::Falcon512Native(_)
            | SignaturesView::MlDsa44Mapped(_)
            | SignaturesView::MlDsa44Native(_) => {
                panic!("expected Ed25519 signatures")
            }
        }
        let sanitized = SanitizedTransactionView::try_new_sanitized(bytes.as_slice()).unwrap();
        assert_eq!(SVMStaticTransaction::signatures(&sanitized), &tx.signatures);
        assert_eq!(view.static_account_keys().len(), 2);

        let instructions: Vec<_> = view.instructions_iter().collect();
        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].program_id_index, 1);
        assert_eq!(instructions[0].accounts, &[0]);
        assert_eq!(instructions[0].data, &[1, 2, 3, 4]);
    }

    const SIGNER_ADDRESSES: [Pubkey; 2] = [
        Pubkey::new_from_array([3; 32]),
        Pubkey::new_from_array([4; 32]),
    ];

    fn v1_signature_scheme_message(scheme_id: u32, addresses: &[Pubkey]) -> Vec<u8> {
        let num_signers = u8::try_from(addresses.len()).unwrap();
        let mut message = vec![v1::V1_PREFIX, num_signers, 0, 0];
        message.extend_from_slice(&((1u32 << 4) | (1 << 5)).to_le_bytes());
        message.extend_from_slice(&[0; 32]); // Lifetime specifier
        message.extend_from_slice(&[0, num_signers]); // Instruction and address counts
        for address in addresses {
            message.extend_from_slice(address.as_ref());
        }
        message.extend_from_slice(&(32 * 1024u32).to_le_bytes()); // Heap size
        message.extend_from_slice(&scheme_id.to_le_bytes());
        message
    }

    #[test]
    fn test_v1_falcon512_mapped_signatures() {
        use crate::result::TransactionViewError;

        let message = v1_signature_scheme_message(1, &SIGNER_ADDRESSES);
        let signatures = [[5; 666], [6; 666]];
        let mut bytes = message.clone();
        bytes.extend_from_slice(signatures.as_flattened());
        let view = SanitizedTransactionView::try_new_sanitized(bytes.as_slice()).unwrap();
        assert_eq!(view.message_data(), message);
        assert_eq!(view.static_account_keys(), &SIGNER_ADDRESSES);
        assert_eq!(view.num_signatures(), 2);
        let config = view.transaction_config().unwrap();
        assert_eq!(config.requested_heap_size(), Some(32 * 1024));
        assert_eq!(config.signature_scheme(), SignatureScheme::Falcon512Mapped);
        match view.signatures_view() {
            SignaturesView::Falcon512Mapped(parsed) => {
                assert!(parsed.iter().eq(&signatures));
                assert_eq!(parsed.get(1), Some(&signatures[1]));
                assert_eq!(parsed.get(2), None);
            }
            SignaturesView::Ed25519(_)
            | SignaturesView::Falcon512Native(_)
            | SignaturesView::MlDsa44Mapped(_)
            | SignaturesView::MlDsa44Native(_) => {
                panic!("expected Falcon-512-Mapped signatures")
            }
        }
        let len = bytes.len();
        assert_eq!(
            UnsanitizedTransactionView::try_new_unsanitized(&bytes[..len - 1]).unwrap_err(),
            TransactionViewError::ParseError
        );
        bytes.push(0);
        assert_eq!(
            UnsanitizedTransactionView::try_new_unsanitized(bytes.as_slice()).unwrap_err(),
            TransactionViewError::ParseError
        );
        let (view, consumed) =
            UnsanitizedTransactionView::try_new_unsanitized_from_prefix(bytes.as_slice()).unwrap();
        assert_eq!(consumed, len);
        assert_eq!(view.data(), &bytes[..len]);
    }

    #[test]
    fn test_v1_falcon512_native_signatures() {
        use crate::result::TransactionViewError;

        let message = v1_signature_scheme_message(2, &SIGNER_ADDRESSES);
        let public_keys = [[5; 897], [6; 897]];
        let signatures = [[7; 666], [8; 666]];
        let mut bytes = message.clone();
        for (key, signature) in public_keys.iter().zip(&signatures) {
            bytes.extend_from_slice(key);
            bytes.extend_from_slice(signature);
        }

        let view = SanitizedTransactionView::try_new_sanitized(bytes.as_slice()).unwrap();
        assert_eq!(view.message_data(), message);
        assert_eq!(view.static_account_keys(), &SIGNER_ADDRESSES);
        assert_eq!(view.num_signatures(), 2);
        assert_eq!(
            view.transaction_config().unwrap().signature_scheme(),
            SignatureScheme::Falcon512Native
        );
        let SignaturesView::Falcon512Native(entries) = view.signatures_view() else {
            panic!("expected Falcon-512-Native signer entries");
        };
        let expected = [
            Falcon512Pair {
                public_key: public_keys[0],
                signature: signatures[0],
            },
            Falcon512Pair {
                public_key: public_keys[1],
                signature: signatures[1],
            },
        ];
        assert!(entries.iter().eq(&expected));
        assert_eq!(entries.get(1), Some(&expected[1]));
        assert_eq!(entries.get(2), None);
        assert_eq!(
            UnsanitizedTransactionView::try_new_unsanitized(&bytes[..bytes.len() - 1]).unwrap_err(),
            TransactionViewError::ParseError
        );

        let len = bytes.len();
        bytes.push(0);
        let (view, consumed) =
            SanitizedTransactionView::try_new_sanitized_from_prefix(bytes.as_slice()).unwrap();
        assert_eq!(consumed, len);
        assert_eq!(view.data(), &bytes[..len]);
    }

    #[test]
    fn test_v1_ml_dsa_44_mapped_signatures() {
        use crate::result::TransactionViewError;

        let addresses = &SIGNER_ADDRESSES[..1];
        let message = v1_signature_scheme_message(3, addresses);
        let signature = [9; 2420];
        let mut bytes = message.clone();
        bytes.extend_from_slice(&signature);

        let view = SanitizedTransactionView::try_new_sanitized(bytes.as_slice()).unwrap();
        assert_eq!(view.message_data(), message);
        assert_eq!(view.static_account_keys(), addresses);
        assert_eq!(view.num_signatures(), 1);
        assert_eq!(
            view.transaction_config().unwrap().signature_scheme(),
            SignatureScheme::MlDsa44Mapped
        );
        let SignaturesView::MlDsa44Mapped(signatures) = view.signatures_view() else {
            panic!("expected ML-DSA-44-Mapped signatures");
        };
        assert!(signatures.iter().eq([&signature]));
        assert_eq!(signatures.get(0), Some(&signature));
        assert_eq!(signatures.get(1), None);
        assert_eq!(
            UnsanitizedTransactionView::try_new_unsanitized(&bytes[..bytes.len() - 1]).unwrap_err(),
            TransactionViewError::ParseError
        );

        let len = bytes.len();
        bytes.push(0);
        let (view, consumed) =
            SanitizedTransactionView::try_new_sanitized_from_prefix(bytes.as_slice()).unwrap();
        assert_eq!(consumed, len);
        assert_eq!(view.data(), &bytes[..len]);
    }

    #[test]
    fn test_v1_ml_dsa_44_native_signatures() {
        use crate::result::TransactionViewError;

        let addresses = &SIGNER_ADDRESSES[..1];
        let message = v1_signature_scheme_message(4, addresses);
        let expected = MlDsa44Pair {
            public_key: [5; 1312],
            signature: [6; 2420],
        };
        let mut bytes = message.clone();
        bytes.extend_from_slice(&expected.public_key);
        bytes.extend_from_slice(&expected.signature);

        let view = SanitizedTransactionView::try_new_sanitized(bytes.as_slice()).unwrap();
        assert_eq!(view.message_data(), message);
        assert_eq!(view.static_account_keys(), addresses);
        assert_eq!(view.num_signatures(), 1);
        assert_eq!(
            view.transaction_config().unwrap().signature_scheme(),
            SignatureScheme::MlDsa44Native
        );
        let SignaturesView::MlDsa44Native(entries) = view.signatures_view() else {
            panic!("expected ML-DSA-44-Native signer entries");
        };
        assert!(entries.iter().eq([&expected]));
        assert_eq!(entries.get(0), Some(&expected));
        assert_eq!(entries.get(1), None);
        assert_eq!(
            UnsanitizedTransactionView::try_new_unsanitized(&bytes[..bytes.len() - 1]).unwrap_err(),
            TransactionViewError::ParseError
        );
    }

    #[test]
    fn test_set_recent_blockhash() {
        for mut tx in [multiple_transfers(), simple_v1_transaction()] {
            let bytes = wincode::serialize(&tx).unwrap();
            let mut view = TransactionView::try_new_sanitized(bytes).unwrap();

            let recent_blockhash = Hash::new_from_array([7; 32]);
            view.set_recent_blockhash(&recent_blockhash);
            assert_eq!(view.recent_blockhash(), &recent_blockhash);

            tx.message.set_recent_blockhash(recent_blockhash);
            assert_eq!(view.data(), wincode::serialize(&tx).unwrap().as_slice());
        }
    }

    fn append_trailing_bytes(transaction_bytes: &[u8]) -> Vec<u8> {
        let mut bytes_with_trailing = transaction_bytes.to_vec();
        bytes_with_trailing.extend_from_slice(&[0xAA; 7]);
        bytes_with_trailing
    }

    #[test]
    fn test_try_new_unsanitized_rejects_trailing_bytes() {
        // given a serialized transaction followed by trailing bytes
        let bytes_with_trailing =
            append_trailing_bytes(&wincode::serialize(&multiple_transfers()).unwrap());

        // when parsing with the strict constructor
        let result = TransactionView::try_new_unsanitized(bytes_with_trailing.as_slice());

        // then parsing fails
        assert!(result.is_err());
    }

    #[test]
    fn test_from_prefix_ignores_trailing_bytes_legacy() {
        // given a serialized legacy transaction followed by trailing bytes
        let transaction_bytes = wincode::serialize(&multiple_transfers()).unwrap();
        let bytes_with_trailing = append_trailing_bytes(&transaction_bytes);

        // when parsing from the prefix of the buffer
        let (view, consumed_len) =
            TransactionView::try_new_unsanitized_from_prefix(bytes_with_trailing.as_slice())
                .unwrap();

        // then the view exposes exactly the transaction, without the trailing bytes
        assert_eq!(consumed_len, transaction_bytes.len());
        assert_eq!(view.data(), transaction_bytes.as_slice());
        assert!(matches!(view.version(), TransactionVersion::Legacy));
        assert_eq!(view.num_instructions(), 2);
    }

    #[test]
    fn test_from_prefix_ignores_trailing_bytes_v1() {
        // given a serialized v1 transaction followed by trailing bytes
        let transaction_bytes = wincode::serialize(&simple_v1_transaction()).unwrap();
        let bytes_with_trailing = append_trailing_bytes(&transaction_bytes);

        // when parsing from the prefix of the buffer
        let (view, consumed_len) =
            TransactionView::try_new_unsanitized_from_prefix(bytes_with_trailing.as_slice())
                .unwrap();

        // then the view exposes exactly the transaction, without the trailing bytes
        assert_eq!(consumed_len, transaction_bytes.len());
        assert_eq!(view.data(), transaction_bytes.as_slice());
        assert!(matches!(view.version(), TransactionVersion::V1));
        match view.signatures_view() {
            SignaturesView::Ed25519(signatures) => assert_eq!(signatures.iter().len(), 1),
            SignaturesView::Falcon512Mapped(_)
            | SignaturesView::Falcon512Native(_)
            | SignaturesView::MlDsa44Mapped(_)
            | SignaturesView::MlDsa44Native(_) => {
                panic!("expected Ed25519 signatures")
            }
        }
    }

    #[test]
    fn test_from_prefix_still_rejects_truncated_transaction() {
        // given a serialized transaction with its last byte removed
        let transaction_bytes = wincode::serialize(&multiple_transfers()).unwrap();
        let truncated_bytes = &transaction_bytes[..transaction_bytes.len() - 1];

        // when parsing from the prefix of the buffer
        let result = TransactionView::try_new_unsanitized_from_prefix(truncated_bytes);

        // then parsing fails
        assert!(result.is_err());
    }

    #[test]
    fn test_sanitized_from_prefix() {
        // given a serialized transaction followed by trailing bytes
        let transaction_bytes = wincode::serialize(&multiple_transfers()).unwrap();
        let bytes_with_trailing = append_trailing_bytes(&transaction_bytes);

        // when parsing from the prefix of the buffer and sanitizing
        let (view, consumed_len) =
            TransactionView::try_new_sanitized_from_prefix(bytes_with_trailing.as_slice()).unwrap();

        // then sanitization passes and the view excludes the trailing bytes
        assert_eq!(consumed_len, transaction_bytes.len());
        assert_eq!(view.data(), transaction_bytes.as_slice());
    }

    #[test]
    fn test_from_prefix_splits_concatenated_transactions_from_bytes_buffer() {
        // given a `Bytes` buffer holding two serialized transactions back-to-back
        let first_transaction_bytes = wincode::serialize(&multiple_transfers()).unwrap();
        let second_transaction_bytes = wincode::serialize(&simple_v1_transaction()).unwrap();
        let buffer = bytes::Bytes::from(
            [
                first_transaction_bytes.as_slice(),
                second_transaction_bytes.as_slice(),
            ]
            .concat(),
        );

        // when parsing the first transaction and continuing from where it ends
        let (first_view, first_consumed_len) =
            TransactionView::try_new_unsanitized_from_prefix(buffer.clone()).unwrap();
        let remaining_buffer = buffer.slice(first_consumed_len..);
        let second_view = TransactionView::try_new_unsanitized(remaining_buffer).unwrap();

        // then each view exposes exactly its own transaction
        assert_eq!(first_view.data(), first_transaction_bytes.as_slice());
        assert!(matches!(first_view.version(), TransactionVersion::Legacy));
        assert_eq!(second_view.data(), second_transaction_bytes.as_slice());
        assert!(matches!(second_view.version(), TransactionVersion::V1));
    }
}
