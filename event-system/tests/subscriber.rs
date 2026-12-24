#![cfg(target_os = "linux")]

mod common;

use {
    crate::common::{
        TEST_CONFIG, TEST_EVENT, TEST_STREAM_NAME, TestContextBuilder, TestEnumEvent, TestEvent,
        assert_received,
    },
    agave_event_system::{
        publisher::PublishError,
        subscriber::{RecvTimeoutError, StreamExplorer, TryRecoverError},
    },
    rstest::rstest,
    std::{
        assert_matches,
        time::{Duration, Instant},
    },
};

#[rstest]
fn recv_timeout_errors_when_no_message_is_published(
    #[values(Duration::ZERO, Duration::from_micros(10))] timeout: Duration,
) {
    let test_context = TestContextBuilder::new()
        .with_policy_enabling_all_streams()
        .build();
    let (_publisher, mut subscriber) = test_context.create_stream_with_subscriber::<TestEvent>();

    let wait_start = Instant::now();
    let recv_result = subscriber.recv_timeout(timeout).map(|_message| ());
    let waited = wait_start.elapsed();

    assert_matches!(recv_result, Err(RecvTimeoutError));
    assert!(
        waited >= timeout,
        "recv_timeout returned after {waited:?}, before the {timeout:?} timeout"
    );
}

#[test]
fn recv_timeout_returns_already_published_message() {
    const LONG_DURATION: Duration = Duration::from_secs(10);

    let test_context = TestContextBuilder::new()
        .with_policy_enabling_all_streams()
        .build();
    let (mut publisher, mut subscriber) = test_context.create_stream_with_subscriber();
    publisher.publish(&TEST_EVENT).unwrap();

    let received_event = subscriber
        .recv_timeout(LONG_DURATION)
        .expect("existing message is already in the stream")
        .decode()
        .unwrap();

    assert_eq!(received_event, TEST_EVENT);
}

#[test]
fn recovered_subscriber_resumes_where_the_dead_subscriber_stopped() {
    let test_context = TestContextBuilder::new()
        .with_policy_enabling_all_streams()
        .build();
    let (mut publisher, mut subscriber) = test_context.create_stream_with_subscriber::<TestEvent>();
    let available_stream = || {
        StreamExplorer::new(test_context.event_system_path())
            .available_streams()
            .next()
            .unwrap()
    };
    publisher.publish(&TEST_EVENT).unwrap();
    drop(subscriber.try_recv().unwrap());
    let slot_index = subscriber.slot_index();
    // A subscriber whose process is killed is never dropped.
    std::mem::forget(subscriber);

    // The queue holds the configured capacity rounded up to a power of two.
    let unread: Vec<u64> = (0..TEST_CONFIG.capacity.next_power_of_two() as u64).collect();
    for &value in &unread {
        publisher.publish(&TestEvent { value }).unwrap();
    }
    assert_matches!(
        publisher.publish(&TEST_EVENT),
        Err(PublishError::FailedToSend)
    );

    // SAFETY: the stream has no slot with this index.
    let invalid = unsafe { available_stream().try_recover(TEST_CONFIG.subscriber_slots) };
    assert_matches!(invalid, Err(TryRecoverError::InvalidSlotIndex));
    // SAFETY: the forgotten subscriber is never used again.
    let mut recovered = unsafe { available_stream().try_recover(slot_index) }
        .unwrap()
        .into_typed::<TestEvent>()
        .unwrap();

    let received: Vec<u64> =
        std::iter::from_fn(|| Some(recovered.try_recv().ok()?.decode().unwrap().value)).collect();
    assert_eq!(received, unread);
    publisher.publish(&TEST_EVENT).unwrap();
    assert_received([&mut recovered]);
}

#[test]
fn into_typed_with_the_wrong_type_gives_the_subscriber_back() {
    let test_context = TestContextBuilder::new()
        .with_policy_enabling_all_streams()
        .build();
    let mut publisher = test_context
        .event_system
        .create_stream::<TestEvent>(TEST_STREAM_NAME, TEST_CONFIG)
        .unwrap()
        .try_create_publisher()
        .unwrap();
    let subscriber = StreamExplorer::new(test_context.event_system_path())
        .available_streams()
        .next()
        .unwrap()
        .try_connect_dynamic()
        .unwrap();

    let error = subscriber.into_typed::<TestEnumEvent>().unwrap_err();
    publisher.publish(&TEST_EVENT).unwrap();
    let mut subscriber = error.subscriber.into_typed::<TestEvent>().unwrap();

    assert_received([&mut subscriber]);
}
