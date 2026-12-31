pub use wincode::ReadError;
use {
    crate::{backend, stream_name::StreamName},
    std::{marker::PhantomData, num::NonZeroUsize, path::PathBuf, time::Duration},
    wincode::Deserialize,
    wincode_dynamic::{Decoder, Fields, RootSchema},
};

/// A [`StreamExplorer`] listens to a given directory for event streams that are created
/// by [`EventSystem::create_stream`](crate::EventSystem::create_stream) in the same
/// directory.
///
/// To subscribe to a stream, simply use the [`StreamExplorer::available_streams] API
/// which yields an iterator over streams that can be subscribed to.
#[derive(Debug)]
pub struct StreamExplorer(backend::StreamExplorer);

impl StreamExplorer {
    pub fn new(event_system_directory: PathBuf) -> Self {
        Self(backend::StreamExplorer::new(event_system_directory))
    }

    /// Iterates over streams that are available to be subscribed to.
    ///
    /// A stream can be subscribed to with [`AvailableStream::try_connect_dynamic`] or
    /// [`AvailableStream::try_connect_typed`].
    pub fn available_streams(&self) -> impl Iterator<Item = AvailableStream> + '_ {
        self.0.available_streams().map(AvailableStream)
    }
}

/// Marker for dynamically reflecting over stream messages.
/// See [`Subscriber`] for details on subscriber modes.
#[derive(Debug)]
pub struct Dynamic;

/// Marker for decoding stream messages into a statically typed `T`.
/// See [`Subscriber`] for details on subscriber modes.
pub struct Typed<T> {
    _marker: PhantomData<fn() -> T>,
}

impl<T> std::fmt::Debug for Typed<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Typed")
            .field("_marker", &self._marker)
            .finish()
    }
}

/// A subscriber to a specific event stream. This
/// subscriber can be created with either [`Dynamic`] mode
/// which lets users dynamically reflect over messages on the stream,
/// or the [`Typed<T>`] mode which returns the T directly if the user
/// knows what T is at compile time.
pub struct Subscriber<Mode> {
    backend: backend::Subscriber,
    mode: PhantomData<Mode>,
}

impl<Mode> std::fmt::Debug for Subscriber<Mode> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Subscriber")
            .field("mode", &std::any::type_name::<Mode>())
            .field("backend", &self.backend)
            .finish()
    }
}

impl<Mode> Subscriber<Mode> {
    /// The name of the stream the subscriber is listening on.
    pub fn stream_name(&self) -> &StreamName {
        self.backend.stream_name()
    }
    /// The name of the type that is sent on the stream.
    pub fn type_name(&self) -> &str {
        self.backend.type_name()
    }

    /// Returns a message if there is any unseen message in the stream.
    pub fn try_recv(&mut self) -> Result<StreamMessage<'_, Mode>, TryRecvError> {
        self.backend.try_recv().map(StreamMessage::new)
    }

    /// Returns a message if there is any unseen message in the stream within the given timeout duration.
    pub fn recv_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<StreamMessage<'_, Mode>, RecvTimeoutError> {
        self.backend.recv_timeout(timeout).map(StreamMessage::new)
    }

    /// Reserves up to `max` currently available messages from one lane.
    /// Dropping the guard consumes the entire reservation, including unread messages.
    pub fn try_recv_batch(
        &mut self,
        max: NonZeroUsize,
    ) -> Result<StreamBatch<'_, Mode>, TryRecvError> {
        self.backend.try_recv_batch(max).map(StreamBatch::new)
    }

    /// Waits for the first message, then reserves up to `max` available on that lane.
    /// Dropping the guard consumes the entire reservation, including unread messages.
    pub fn recv_batch_timeout(
        &mut self,
        max: NonZeroUsize,
        timeout: Duration,
    ) -> Result<StreamBatch<'_, Mode>, RecvTimeoutError> {
        self.backend
            .recv_batch_timeout(max, timeout)
            .map(StreamBatch::new)
    }

    /// Returns the [`LaneMetadata`] of every lane of the stream, including lanes
    /// that no publisher holds.
    pub fn lanes_metadata(&self) -> LanesMetadata {
        LanesMetadata(self.backend.lanes_metadata())
    }

    fn new(backend: backend::Subscriber) -> Self {
        Self {
            backend,
            mode: PhantomData,
        }
    }
}

/// A message received from a stream with [`Subscriber::try_recv`].
pub struct StreamMessage<'a, Mode> {
    backend: backend::StreamMessage<'a>,
    mode: PhantomData<Mode>,
}

impl<Mode> std::fmt::Debug for StreamMessage<'_, Mode> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StreamMessage")
            .field("mode", &std::any::type_name::<Mode>())
            .field("backend", &self.backend)
            .finish()
    }
}

impl<'a, Mode> StreamMessage<'a, Mode> {
    /// [`LaneMetadata`] of the lane this message was published on.
    pub fn lane_metadata(&self) -> LaneMetadata<'_> {
        LaneMetadata(self.backend.lane_metadata())
    }

    fn new(backend: backend::StreamMessage<'a>) -> Self {
        Self {
            backend,
            mode: PhantomData,
        }
    }
}

impl<T> StreamMessage<'_, Typed<T>>
where
    T: for<'de> Deserialize<'de, Dst = T>,
{
    pub fn decode(&self) -> Result<T, ReadError> {
        wincode::deserialize(self.backend.payload())
    }
}

impl<'a> StreamMessage<'a, Dynamic> {
    /// Decodes the message into a [`DecodedMessage`], whose fields can be
    /// reflected over.
    pub fn decode<'de>(&'de self) -> Result<DecodedMessage<'a, 'de>, ReadError> {
        decode_dynamic(self.backend.schema(), self.backend.payload())
    }
}

fn decode_dynamic<'a, 'de>(
    schema: &'a RootSchema,
    payload: &'de [u8],
) -> Result<DecodedMessage<'a, 'de>, ReadError> {
    Ok(match Decoder::new(schema) {
        Decoder::Struct(schema_decoder) => DecodedMessage::Struct {
            fields: schema_decoder.fields(payload),
        },
        Decoder::Enum(enum_decoder) => {
            let variant_decoder = enum_decoder.decode_variant(payload)?;
            DecodedMessage::Enum {
                variant_name: variant_decoder.variant_name(),
                fields: variant_decoder.fields(),
            }
        }
    })
}

/// A nonempty batch of consecutive messages from a single lane.
///
/// Dropping the batch consumes all reserved messages, including
/// those that have not been read.
#[derive(Debug)]
pub struct StreamBatch<'a, Mode> {
    backend: backend::StreamBatch<'a>,
    mode: PhantomData<Mode>,
}

impl<'a, Mode> StreamBatch<'a, Mode> {
    fn new(backend: backend::StreamBatch<'a>) -> Self {
        Self {
            backend,
            mode: PhantomData,
        }
    }

    /// Number of reserved cells, always positive.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.backend.len()
    }

    /// The lane shared by all reserved messages.
    pub fn lane_metadata(&self) -> LaneMetadata<'_> {
        LaneMetadata(self.backend.lane_metadata())
    }

    /// Borrows an item until the guard is released, or returns None outside its bounds.
    pub fn get(&self, index: usize) -> Option<BatchItem<'_, Mode>> {
        Some(BatchItem {
            payload: self.backend.get(index)?,
            schema: self.backend.schema(),
            mode: PhantomData,
        })
    }

    /// Borrows the reserved messages in publication order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = BatchItem<'_, Mode>> + '_ {
        (0..self.len()).map(|i| self.get(i).expect("index in reservation"))
    }
}

/// One message borrowed from a [`StreamBatch`].
#[derive(Debug)]
pub struct BatchItem<'a, Mode> {
    payload: &'a [u8],
    schema: &'a RootSchema,
    mode: PhantomData<Mode>,
}

impl<T: for<'de> Deserialize<'de, Dst = T>> BatchItem<'_, Typed<T>> {
    /// Decodes this message using the schema checked at connection.
    pub fn decode(&self) -> Result<T, ReadError> {
        wincode::deserialize(self.payload)
    }
}

impl<'a> BatchItem<'a, Dynamic> {
    /// Reflects over this message using the stream schema.
    pub fn decode(&self) -> Result<DecodedMessage<'a, 'a>, ReadError> {
        decode_dynamic(self.schema, self.payload)
    }
}

/// The [`LaneMetadata`] of every lane of a stream.
#[derive(Debug)]
pub struct LanesMetadata(backend::LanesMetadata);

impl LanesMetadata {
    /// Iterates over the [`LaneMetadata`] of each lane, in lane order.
    pub fn iter(&self) -> impl Iterator<Item = LaneMetadata<'_>> + '_ {
        self.0.iter().map(LaneMetadata)
    }
}

/// Metadata of a lane of a stream.
#[derive(Clone, Copy, Debug)]
pub struct LaneMetadata<'a>(backend::LaneMetadata<'a>);

impl LaneMetadata<'_> {
    /// The index of this lane in the stream.
    pub fn lane(&self) -> usize {
        self.0.lane()
    }

    /// The number of events that could not be published on this lane because
    /// subscribers did not consume them fast enough.
    pub fn rejected_items(&self) -> u64 {
        self.0.rejected_items()
    }
}

/// A discovered stream that can be connected to.
#[derive(Debug)]
pub struct AvailableStream(backend::AvailableStream);

impl AvailableStream {
    /// The name of the available stream.
    pub fn stream_name(&self) -> &StreamName {
        self.0.stream_name()
    }

    /// The name of the type that is sent on the stream.
    pub fn type_name(&self) -> &str {
        self.0.type_name()
    }

    /// Attempts to connect to the stream with dynamic decoding of the messages.
    ///
    /// This method should be used over [`try_connect_typed`](Self::try_connect_typed) when you don't know what
    /// concrete rust type is sent on the stream.
    pub fn try_connect_dynamic(self) -> Result<Subscriber<Dynamic>, TryConnectError> {
        self.0.try_connect().map(Subscriber::<Dynamic>::new)
    }

    /// Attempts to connect to the stream with static decoding of the messages into a concrete type `T`.
    ///
    /// If you don't know at compile time what type the stream contains you should instead use
    /// [`try_connect_dynamic`](Self::try_connect_dynamic).
    pub fn try_connect_typed<T: wincode_dynamic::SchemaDynamic>(
        self,
    ) -> Result<Subscriber<Typed<T>>, TryConnectTypedError> {
        let expected_schema = T::schema();
        let actual_schema = self.0.stream_schema();

        if expected_schema != *actual_schema {
            return Err(TryConnectTypedError::SchemaMismatch(Box::new(
                SchemaMismatch {
                    expected: expected_schema,
                    actual: actual_schema.clone(),
                },
            )));
        }

        self.0
            .try_connect()
            .map(Subscriber::<Typed<T>>::new)
            .map_err(TryConnectTypedError::Connection)
    }
}

/// Errors that can arise when trying to receive an event on a specific event stream
/// through a subscriber.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum TryRecvError {
    #[error("the stream has no new message")]
    Empty,
}

/// An error if no new message is observed on a stream within a timeout duration.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
#[error("the stream had no new message within the timeout")]
pub struct RecvTimeoutError;

#[derive(Debug, thiserror::Error)]
pub enum TryConnectTypedError {
    #[error("stream schema does not match the requested type")]
    SchemaMismatch(Box<SchemaMismatch>),

    #[error(transparent)]
    Connection(#[from] TryConnectError),
}

#[derive(Debug)]
pub struct SchemaMismatch {
    pub expected: RootSchema,
    pub actual: RootSchema,
}

#[derive(Debug, thiserror::Error)]
pub enum TryConnectError {
    #[error("the stream has no available subscriber slots")]
    SubscriberSlotsExhausted,
}

/// A decoded dynamically typed message. Messages can either be an enum or a struct.
#[derive(Debug)]
pub enum DecodedMessage<'a, 'de> {
    Struct {
        fields: Fields<'a, 'de, &'de [u8]>,
    },
    Enum {
        fields: Fields<'a, 'de, &'de [u8]>,
        variant_name: &'a str,
    },
}
