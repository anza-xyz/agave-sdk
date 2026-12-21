use {
    crate::{
        AgaveHandshakeError, ClientHandshakeError, ClientLogon, ProtocolVersions,
        SessionSetupError,
        client::{connect, connect_path},
        server::Server,
        shared::MAX_WORKERS,
    },
    agave_scheduler_bindings::{
        CheckResponseRegion, CheckWorkerToPackMessage, ExecutionResponseRegion,
        ExecutionWorkerToPackMessage, PackToCheckWorkerMessage, PackToExecutionWorkerMessage,
        ProgressMessage, SharableTransactionBatchRegion, SharableTransactionRegion,
        TpuToPackMessage,
    },
    std::{assert_matches, time::Duration},
    tempfile::NamedTempFile,
};

#[test]
fn handshake_version_matches_crate_major() {
    assert_eq!(crate::version(), 11);
    assert_eq!(ProtocolVersions::current().handshake, crate::version());
}

#[test]
fn reject_version_mismatches() {
    let current = ProtocolVersions::current();
    let mismatched_versions = [
        ProtocolVersions {
            handshake: current.handshake.checked_add(1).unwrap(),
            ..current
        },
        ProtocolVersions {
            scheduler_bindings: current.scheduler_bindings.checked_add(1).unwrap(),
            ..current
        },
        ProtocolVersions {
            shaq: current.shaq.checked_add(1).unwrap(),
            ..current
        },
        ProtocolVersions {
            rts_alloc: current.rts_alloc.checked_add(1).unwrap(),
            ..current
        },
    ];

    for client_versions in mismatched_versions {
        let ipc = NamedTempFile::new().unwrap();
        std::fs::remove_file(ipc.path()).unwrap();
        let mut server = Server::new(ipc.path()).unwrap();
        let server_handle = std::thread::spawn(move || {
            let Err(AgaveHandshakeError::Version { server, client }) = server.accept() else {
                panic!();
            };
            assert_eq!(server, current);
            assert_eq!(client, client_versions);
        });

        let result = connect_path(
            ipc.path(),
            ClientLogon::default(),
            Duration::from_secs(1),
            client_versions,
        );
        let Err(ClientHandshakeError::Rejected(reason)) = result else {
            panic!();
        };
        assert_eq!(
            reason,
            format!("Version; server=({current}); client=({client_versions})")
        );
        server_handle.join().unwrap();
    }
}

#[test]
fn message_passing_on_all_queues() {
    let ipc = NamedTempFile::new().unwrap();
    std::fs::remove_file(ipc.path()).unwrap();
    let mut server = Server::new(ipc.path()).unwrap();

    // Test messages.
    let tpu_to_pack = TpuToPackMessage {
        transaction: SharableTransactionRegion {
            offset: 10,
            length: 5,
        },
        flags: 21,
        src_addr: [4; 16],
    };
    let progress_tracker = ProgressMessage {
        leader_state: agave_scheduler_bindings::LEADER_READY,
        current_slot_progress: 32,
        epoch: 7,
        current_slot: 3,
        next_leader_slot: 12,
        leader_range_end: 16,
        remaining_cost_units: 12_000_000,
        remaining_allocated_accounts_data_size: 20_000_000,
        remaining_entry_bytes: 18_000_000,
        latest_blockhash: [42; 32],
        target_bank_time_ms: 0,
    };
    let batch = SharableTransactionBatchRegion {
        num_transactions: 5,
        transactions_offset: 100,
    };
    let pack_to_check_worker = PackToCheckWorkerMessage { flags: 123, batch };
    let pack_to_worker = PackToExecutionWorkerMessage {
        flags: 1,
        max_working_slot: 100,
        batch,
    };
    let check_worker_to_pack = CheckWorkerToPackMessage {
        batch,
        processed_code: agave_scheduler_bindings::processed_codes::PROCESSED,
        responses: CheckResponseRegion {
            num_transaction_responses: 2,
            transaction_responses_offset: 1,
        },
        block_cost_limit: 60_000_000,
        allocated_accounts_data_size_limit: 100_000_000,
        entry_bytes_limit: 20_971_520,
    };
    let worker_to_pack = ExecutionWorkerToPackMessage {
        batch,
        processed_code: agave_scheduler_bindings::processed_codes::PROCESSED,
        responses: ExecutionResponseRegion {
            num_transaction_responses: 2,
            transaction_responses_offset: 1,
        },
    };

    let server_handle = std::thread::spawn(move || {
        let mut session = server.accept().unwrap();

        // Send a tpu_to_pack message.
        session.tpu_to_pack.producer.try_write(tpu_to_pack).unwrap();

        // Send a progress_tracker message.
        session
            .progress_tracker
            .try_write(progress_tracker)
            .unwrap();

        assert_eq!(session.check_workers.len(), 2);
        assert_eq!(session.simulate_workers.len(), 2);

        // Receive pack_to_check_worker messages.
        let mut check_messages = Vec::new();
        while check_messages.len() < session.check_workers.len() {
            for worker in &session.check_workers {
                if let Some(msg) = worker.pack_to_check_worker.try_read() {
                    check_messages.push(msg);
                }
            }
        }
        assert_eq!(
            check_messages,
            vec![
                pack_to_check_worker,
                PackToCheckWorkerMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: pack_to_check_worker.batch.num_transactions + 1,
                        ..pack_to_check_worker.batch
                    },
                    ..pack_to_check_worker
                }
            ]
        );

        // Send check_worker_to_pack messages.
        for (i, worker) in session.check_workers.iter().enumerate() {
            worker
                .check_worker_to_pack
                .try_write(CheckWorkerToPackMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: check_worker_to_pack.batch.num_transactions + i as u8,
                        ..check_worker_to_pack.batch
                    },
                    ..check_worker_to_pack
                })
                .unwrap();
        }

        // Both simulate workers consume the shared execution request queue.
        let mut simulate_messages = Vec::new();
        while simulate_messages.len() < session.simulate_workers.len() {
            for worker in &session.simulate_workers {
                if let Some(msg) = worker.pack_to_simulate_worker.try_read() {
                    simulate_messages.push(msg);
                }
            }
        }
        assert_eq!(
            simulate_messages,
            vec![
                pack_to_worker,
                PackToExecutionWorkerMessage {
                    max_working_slot: pack_to_worker.max_working_slot + 1,
                    ..pack_to_worker
                }
            ]
        );
        for (i, worker) in session.simulate_workers.iter().enumerate() {
            worker
                .simulate_worker_to_pack
                .try_write(ExecutionWorkerToPackMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: worker_to_pack.batch.num_transactions + i as u8,
                        ..worker_to_pack.batch
                    },
                    ..worker_to_pack
                })
                .unwrap();
        }

        // Receive pack_to_worker messages.
        for (i, worker) in session.workers.iter_mut().enumerate() {
            let msg = loop {
                if let Some(msg) = worker.pack_to_worker.try_read() {
                    break msg;
                }
            };
            assert_eq!(
                PackToExecutionWorkerMessage {
                    max_working_slot: pack_to_worker.max_working_slot + i as u64,
                    ..pack_to_worker
                },
                msg
            );
        }

        // Send worker_to_pack messages.
        for (i, worker) in session.workers.iter_mut().enumerate() {
            worker
                .worker_to_pack
                .try_write(ExecutionWorkerToPackMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: worker_to_pack.batch.num_transactions + i as u8,
                        ..worker_to_pack.batch
                    },
                    ..worker_to_pack
                })
                .unwrap();
        }
    });
    let client_handle = std::thread::spawn(move || {
        let mut session = connect(
            ipc,
            ClientLogon {
                worker_count: 4,
                check_worker_count: 2,
                simulate_worker_count: 2,
                allocator_size: 1024 * 1024 * 1024,
                allocator_handles: 3,
                tpu_to_pack_capacity: 65536,
                progress_tracker_capacity: 256,
                pack_to_worker_capacity: 1024,
                worker_to_pack_capacity: 1024,
                pack_to_check_worker_capacity: 1024,
                check_worker_to_pack_capacity: 1024,
                pack_to_simulate_worker_capacity: 1024,
                simulate_worker_to_pack_capacity: 1024,
            },
            Duration::from_secs(1),
        )
        .unwrap();

        // Receive tpu_to_pack message.
        let msg = loop {
            if let Some(msg) = session.tpu_to_pack.try_read() {
                break msg;
            };
        };
        assert_eq!(msg, tpu_to_pack);

        // Receive progress_tracker message.
        let msg = loop {
            if let Some(msg) = session.progress_tracker.try_read() {
                break msg;
            };
        };
        assert_eq!(msg, progress_tracker);

        // Send pack_to_check_worker messages.
        for i in 0..2 {
            session
                .check_workers
                .as_ref()
                .unwrap()
                .pack_to_check_worker
                .try_write(PackToCheckWorkerMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: pack_to_check_worker.batch.num_transactions + i,
                        ..pack_to_check_worker.batch
                    },
                    ..pack_to_check_worker
                })
                .unwrap();
        }

        // Receive check_worker_to_pack messages.
        let mut check_messages = Vec::new();
        while check_messages.len() < 2 {
            if let Some(msg) = session
                .check_workers
                .as_ref()
                .unwrap()
                .check_worker_to_pack
                .try_read()
            {
                check_messages.push(msg);
            }
        }
        assert_eq!(
            check_messages,
            vec![
                check_worker_to_pack,
                CheckWorkerToPackMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: check_worker_to_pack.batch.num_transactions + 1,
                        ..check_worker_to_pack.batch
                    },
                    ..check_worker_to_pack
                }
            ]
        );

        for i in 0..2 {
            session
                .simulate_workers
                .as_ref()
                .unwrap()
                .pack_to_simulate_worker
                .try_write(PackToExecutionWorkerMessage {
                    max_working_slot: pack_to_worker.max_working_slot + i,
                    ..pack_to_worker
                })
                .unwrap();
        }
        let mut simulate_messages = Vec::new();
        while simulate_messages.len() < 2 {
            if let Some(msg) = session
                .simulate_workers
                .as_ref()
                .unwrap()
                .simulate_worker_to_pack
                .try_read()
            {
                simulate_messages.push(msg);
            }
        }
        assert_eq!(
            simulate_messages,
            vec![
                worker_to_pack,
                ExecutionWorkerToPackMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: worker_to_pack.batch.num_transactions + 1,
                        ..worker_to_pack.batch
                    },
                    ..worker_to_pack
                }
            ]
        );

        // Send pack_to_worker messages.
        for (i, worker) in session.workers.iter_mut().enumerate() {
            worker
                .pack_to_worker
                .try_write(PackToExecutionWorkerMessage {
                    max_working_slot: pack_to_worker.max_working_slot + i as u64,
                    ..pack_to_worker
                })
                .unwrap();
        }

        // Receive worker_to_pack messages.
        for (i, worker) in session.workers.iter_mut().enumerate() {
            let msg = loop {
                if let Some(msg) = worker.worker_to_pack.try_read() {
                    break msg;
                }
            };
            assert_eq!(
                ExecutionWorkerToPackMessage {
                    batch: SharableTransactionBatchRegion {
                        num_transactions: worker_to_pack.batch.num_transactions + i as u8,
                        ..worker_to_pack.batch
                    },
                    ..worker_to_pack
                },
                msg
            );
        }
    });

    client_handle.join().unwrap();
    server_handle.join().unwrap();
}

#[test]
fn local_session_message_passing_on_all_queues() {
    let logon = ClientLogon {
        worker_count: 2,
        check_worker_count: 2,
        simulate_worker_count: 0,
        allocator_size: 64 * 1024 * 1024,
        allocator_handles: 1,
        tpu_to_pack_capacity: 2,
        progress_tracker_capacity: 2,
        pack_to_worker_capacity: 2,
        worker_to_pack_capacity: 2,
        pack_to_check_worker_capacity: 2,
        check_worker_to_pack_capacity: 2,
        pack_to_simulate_worker_capacity: 0,
        simulate_worker_to_pack_capacity: 0,
    };
    let (mut agave, mut client) = crate::setup_local_session(logon).unwrap();
    assert_eq!(agave.workers.len(), logon.worker_count);
    assert_eq!(client.workers.len(), logon.worker_count);
    assert_eq!(agave.check_workers.len(), logon.check_worker_count);

    // Test messages.
    let tpu_to_pack = TpuToPackMessage {
        transaction: SharableTransactionRegion {
            offset: 10,
            length: 5,
        },
        flags: 21,
        src_addr: [4; 16],
    };
    let progress_tracker = ProgressMessage {
        leader_state: agave_scheduler_bindings::LEADER_READY,
        current_slot_progress: 32,
        epoch: 7,
        current_slot: 3,
        next_leader_slot: 12,
        leader_range_end: 16,
        remaining_cost_units: 12_000_000,
        remaining_allocated_accounts_data_size: 20_000_000,
        remaining_entry_bytes: 18_000_000,
        latest_blockhash: [42; 32],
        target_bank_time_ms: 0,
    };
    let batch = SharableTransactionBatchRegion {
        num_transactions: 5,
        transactions_offset: 100,
    };
    let pack_to_check_worker = PackToCheckWorkerMessage { flags: 123, batch };
    let pack_to_worker = PackToExecutionWorkerMessage {
        flags: 1,
        max_working_slot: 100,
        batch,
    };
    let check_worker_to_pack = CheckWorkerToPackMessage {
        batch,
        processed_code: agave_scheduler_bindings::processed_codes::PROCESSED,
        responses: CheckResponseRegion {
            num_transaction_responses: 2,
            transaction_responses_offset: 1,
        },
        block_cost_limit: 60_000_000,
        allocated_accounts_data_size_limit: 100_000_000,
        entry_bytes_limit: 20_971_520,
    };
    let worker_to_pack = ExecutionWorkerToPackMessage {
        batch,
        processed_code: agave_scheduler_bindings::processed_codes::PROCESSED,
        responses: ExecutionResponseRegion {
            num_transaction_responses: 2,
            transaction_responses_offset: 1,
        },
    };

    agave.tpu_to_pack.producer.try_write(tpu_to_pack).unwrap();
    assert_eq!(client.tpu_to_pack.try_read(), Some(tpu_to_pack));
    agave.progress_tracker.try_write(progress_tracker).unwrap();
    assert_eq!(client.progress_tracker.try_read(), Some(progress_tracker));

    for (agave_worker, client_worker) in agave.workers.iter_mut().zip(&mut client.workers) {
        client_worker
            .pack_to_worker
            .try_write(pack_to_worker)
            .unwrap();
        assert_eq!(agave_worker.pack_to_worker.try_read(), Some(pack_to_worker));
        agave_worker
            .worker_to_pack
            .try_write(worker_to_pack)
            .unwrap();
        assert_eq!(
            client_worker.worker_to_pack.try_read(),
            Some(worker_to_pack)
        );
    }
    for worker in &agave.check_workers {
        client
            .check_workers
            .as_ref()
            .unwrap()
            .pack_to_check_worker
            .try_write(pack_to_check_worker)
            .unwrap();
        assert_eq!(
            worker.pack_to_check_worker.try_read(),
            Some(pack_to_check_worker)
        );
        worker
            .check_worker_to_pack
            .try_write(check_worker_to_pack)
            .unwrap();
        assert_eq!(
            client
                .check_workers
                .as_ref()
                .unwrap()
                .check_worker_to_pack
                .try_read(),
            Some(check_worker_to_pack)
        );
    }
}

#[test]
fn local_session_rejects_invalid_worker_count() {
    for count in [0, MAX_WORKERS.checked_add(1).unwrap(), usize::MAX] {
        let result = crate::setup_local_session(ClientLogon {
            worker_count: count,
            check_worker_count: 1,
            simulate_worker_count: 0,
            allocator_handles: 1,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(SessionSetupError::Server(AgaveHandshakeError::WorkerCount(actual))) if actual == count
        );
    }
}

#[test]
fn local_session_rejects_invalid_check_worker_count() {
    for count in [MAX_WORKERS.checked_add(1).unwrap(), usize::MAX] {
        let result = crate::setup_local_session(ClientLogon {
            worker_count: 1,
            check_worker_count: count,
            simulate_worker_count: 0,
            allocator_handles: 1,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(SessionSetupError::Server(AgaveHandshakeError::CheckWorkerCount(actual))) if actual == count
        );
    }
}

#[test]
fn local_session_rejects_invalid_allocator_handles() {
    for count in [0, u32::MAX as usize - 2, usize::MAX] {
        let result = crate::setup_local_session(ClientLogon {
            worker_count: 1,
            check_worker_count: 1,
            simulate_worker_count: 0,
            allocator_handles: count,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(SessionSetupError::Server(AgaveHandshakeError::AllocatorHandles(actual))) if actual == count
        );
    }
}

#[test]
fn setup_session_rejects_invalid_worker_counts() {
    for count in [0, MAX_WORKERS.checked_add(1).unwrap(), usize::MAX] {
        let result = Server::setup_session(ClientLogon {
            worker_count: count,
            check_worker_count: 1,
            simulate_worker_count: 0,
            allocator_handles: 1,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(AgaveHandshakeError::WorkerCount(actual)) if actual == count
        );
    }
}

#[test]
fn setup_session_rejects_invalid_check_worker_counts() {
    for count in [MAX_WORKERS.checked_add(1).unwrap(), usize::MAX] {
        let result = Server::setup_session(ClientLogon {
            worker_count: 1,
            check_worker_count: count,
            simulate_worker_count: 0,
            allocator_handles: 1,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(AgaveHandshakeError::CheckWorkerCount(actual)) if actual == count
        );
    }
}

#[test]
fn setup_session_rejects_invalid_simulate_worker_counts() {
    for count in [MAX_WORKERS.checked_add(1).unwrap(), usize::MAX] {
        let result = Server::setup_session(ClientLogon {
            worker_count: 1,
            simulate_worker_count: count,
            allocator_handles: 1,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(AgaveHandshakeError::SimulateWorkerCount(actual)) if actual == count
        );
    }
}

#[test]
fn setup_session_rejects_invalid_allocator_handles() {
    for count in [0, u32::MAX as usize - 2, usize::MAX] {
        let result = Server::setup_session(ClientLogon {
            worker_count: 1,
            check_worker_count: 1,
            simulate_worker_count: 0,
            allocator_handles: count,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(AgaveHandshakeError::AllocatorHandles(actual)) if actual == count
        );
    }
}

#[test]
fn local_session_rejects_unrepresentable_allocator_sizes() {
    for size in [usize::MAX, isize::MAX as usize] {
        let result = crate::setup_local_session(ClientLogon {
            worker_count: 1,
            check_worker_count: 1,
            simulate_worker_count: 0,
            allocator_handles: 1,
            allocator_size: size,
            ..ClientLogon::default()
        });
        assert_matches!(
            result.err(),
            Some(SessionSetupError::Server(AgaveHandshakeError::AllocatorSize(actual))) if actual == size
        );
    }
}

#[test]
fn local_session_rejects_unrepresentable_queue_capacities() {
    let logon = ClientLogon {
        worker_count: 1,
        check_worker_count: 1,
        simulate_worker_count: 1,
        allocator_handles: 1,
        // An undersized allocator ensures queue validation happens before allocation.
        allocator_size: 0,
        ..ClientLogon::default()
    };
    // Exercise power-of-two rounding and multiplication overflow for every message type.
    for capacity in [usize::MAX, 1usize << (usize::BITS - 1)] {
        for (expected_field, logon) in [
            (
                "tpu_to_pack_capacity",
                ClientLogon {
                    tpu_to_pack_capacity: capacity,
                    ..logon
                },
            ),
            (
                "progress_tracker_capacity",
                ClientLogon {
                    progress_tracker_capacity: capacity,
                    ..logon
                },
            ),
            (
                "pack_to_worker_capacity",
                ClientLogon {
                    pack_to_worker_capacity: capacity,
                    ..logon
                },
            ),
            (
                "worker_to_pack_capacity",
                ClientLogon {
                    worker_to_pack_capacity: capacity,
                    ..logon
                },
            ),
            (
                "pack_to_check_worker_capacity",
                ClientLogon {
                    pack_to_check_worker_capacity: capacity,
                    ..logon
                },
            ),
            (
                "check_worker_to_pack_capacity",
                ClientLogon {
                    check_worker_to_pack_capacity: capacity,
                    ..logon
                },
            ),
            (
                "pack_to_simulate_worker_capacity",
                ClientLogon {
                    pack_to_simulate_worker_capacity: capacity,
                    ..logon
                },
            ),
            (
                "simulate_worker_to_pack_capacity",
                ClientLogon {
                    simulate_worker_to_pack_capacity: capacity,
                    ..logon
                },
            ),
        ] {
            let result = crate::setup_local_session(logon);
            let Err(SessionSetupError::Server(AgaveHandshakeError::QueueCapacity {
                field,
                capacity: actual,
            })) = result
            else {
                panic!("expected QueueCapacity error for {expected_field}={capacity}");
            };
            assert_eq!(field, expected_field);
            assert_eq!(actual, capacity);
        }
    }
}

#[test]
fn queue_payload_size_boundary_is_checked() {
    // The rounded payload capacity leaves no room for the header, or overflows itself.
    let logon = ClientLogon {
        worker_count: 1,
        check_worker_count: 1,
        simulate_worker_count: 0,
        allocator_handles: 1,
        progress_tracker_capacity: (usize::MAX / core::mem::size_of::<ProgressMessage>())
            .checked_next_power_of_two()
            .unwrap(),
        ..ClientLogon::default()
    };
    let Err(AgaveHandshakeError::QueueCapacity { field, capacity }) = logon.validate() else {
        panic!("expected QueueCapacity error");
    };
    assert_eq!(field, "progress_tracker_capacity");
    assert_eq!(capacity, logon.progress_tracker_capacity);
}

#[test]
fn file_size_rounding_is_checked() {
    for page_size in [
        crate::shared::PageSize::Standard,
        crate::shared::PageSize::Huge,
    ] {
        let bytes = page_size.bytes();
        let largest = (crate::shared::POINTER_OFFSET_LIMIT / bytes) * bytes;
        assert_eq!(crate::shared::checked_file_size(1, page_size), Some(bytes));
        assert_eq!(
            crate::shared::checked_file_size(largest, page_size),
            Some(largest)
        );
        assert_eq!(
            crate::shared::checked_file_size(largest.checked_add(1).unwrap(), page_size),
            None
        );
        assert_eq!(
            crate::shared::checked_file_size(usize::MAX, page_size),
            None
        );
    }
}

#[test]
fn reject_unrepresentable_sizes_over_socket() {
    let logon = ClientLogon {
        worker_count: 1,
        check_worker_count: 1,
        simulate_worker_count: 0,
        allocator_handles: 1,
        ..ClientLogon::default()
    };
    for logon in [
        ClientLogon {
            allocator_size: usize::MAX,
            ..logon
        },
        ClientLogon {
            tpu_to_pack_capacity: usize::MAX,
            ..logon
        },
    ] {
        let ipc = NamedTempFile::new().unwrap();
        std::fs::remove_file(ipc.path()).unwrap();
        let mut server = Server::new(ipc.path()).unwrap();
        let expected = logon.validate().unwrap_err().to_string();
        let server_handle = std::thread::spawn(move || {
            let error = server.accept().err().expect("expected setup rejection");
            assert_eq!(error.to_string(), expected);
        });
        let result = connect(ipc, logon, Duration::from_secs(1));
        let Err(ClientHandshakeError::Rejected(reason)) = result else {
            panic!("expected rejection for an unrepresentable size");
        };
        assert_eq!(reason, logon.validate().unwrap_err().to_string());
        server_handle.join().unwrap();
    }
}

#[test]
fn check_worker_queues_use_dedicated_capacities() {
    const CHECK_REQUEST_CAPACITY: usize = 1 << 18;
    const CHECK_RESPONSE_CAPACITY: usize = 1 << 19;
    const SIMULATE_REQUEST_CAPACITY: usize = 1 << 17;
    const SIMULATE_RESPONSE_CAPACITY: usize = 1 << 16;

    let logon = ClientLogon {
        worker_count: 1,
        check_worker_count: 1,
        simulate_worker_count: 1,
        allocator_size: 64 * 1024 * 1024,
        allocator_handles: 1,
        tpu_to_pack_capacity: 2,
        progress_tracker_capacity: 2,
        pack_to_worker_capacity: 2,
        worker_to_pack_capacity: 2,
        pack_to_check_worker_capacity: CHECK_REQUEST_CAPACITY,
        check_worker_to_pack_capacity: CHECK_RESPONSE_CAPACITY,
        pack_to_simulate_worker_capacity: SIMULATE_REQUEST_CAPACITY,
        simulate_worker_to_pack_capacity: SIMULATE_RESPONSE_CAPACITY,
    };
    let (_agave, files) = Server::setup_session(logon).unwrap();

    assert!(
        files[5].metadata().unwrap().len()
            >= u64::try_from(shaq::mpmc::minimum_file_size::<PackToCheckWorkerMessage>(
                CHECK_REQUEST_CAPACITY
            ))
            .unwrap()
    );
    assert!(
        files[6].metadata().unwrap().len()
            >= u64::try_from(shaq::mpmc::minimum_file_size::<CheckWorkerToPackMessage>(
                CHECK_RESPONSE_CAPACITY
            ))
            .unwrap()
    );
    assert_eq!(files.len(), 9);
    assert!(
        files[7].metadata().unwrap().len()
            >= u64::try_from(
                shaq::mpmc::minimum_file_size::<PackToExecutionWorkerMessage>(
                    SIMULATE_REQUEST_CAPACITY
                )
            )
            .unwrap()
    );
    assert!(
        files[8].metadata().unwrap().len()
            >= u64::try_from(
                shaq::mpmc::minimum_file_size::<ExecutionWorkerToPackMessage>(
                    SIMULATE_RESPONSE_CAPACITY
                )
            )
            .unwrap()
    );

    // SAFETY: These files came directly from server setup and their client endpoints have not
    // been joined. Their order and message types are unchanged.
    unsafe { crate::client::setup_session(&logon, files).unwrap() };
}

#[test]
fn accept_worker_count_max() {
    let ipc = NamedTempFile::new().unwrap();
    std::fs::remove_file(ipc.path()).unwrap();
    let mut server = Server::new(ipc.path()).unwrap();

    let server_handle = std::thread::spawn(move || {
        let res = server.accept();
        assert!(res.is_ok());
    });
    let client_handle = std::thread::spawn(move || {
        let res = connect(
            ipc,
            ClientLogon {
                worker_count: MAX_WORKERS,
                check_worker_count: 1,
                simulate_worker_count: MAX_WORKERS,
                allocator_size: 1024 * 1024 * 1024,
                allocator_handles: 3,
                tpu_to_pack_capacity: 65536,
                progress_tracker_capacity: 256,
                pack_to_worker_capacity: 1024,
                worker_to_pack_capacity: 1024,
                pack_to_check_worker_capacity: 1024,
                check_worker_to_pack_capacity: 1024,
                pack_to_simulate_worker_capacity: 1024,
                simulate_worker_to_pack_capacity: 1024,
            },
            Duration::from_secs(1),
        );
        assert!(res.is_ok());
    });

    client_handle.join().unwrap();
    server_handle.join().unwrap();
}

#[test]
fn reject_worker_count_low() {
    let ipc = NamedTempFile::new().unwrap();
    std::fs::remove_file(ipc.path()).unwrap();
    let mut server = Server::new(ipc.path()).unwrap();

    let server_handle = std::thread::spawn(move || {
        let res = server.accept();
        let Err(AgaveHandshakeError::WorkerCount(count)) = res else {
            panic!();
        };
        assert_eq!(count, 0);
    });
    let client_handle = std::thread::spawn(move || {
        let res = connect(
            ipc,
            ClientLogon {
                worker_count: 0,
                check_worker_count: 1,
                simulate_worker_count: 0,
                allocator_size: 1024 * 1024 * 1024,
                allocator_handles: 3,
                tpu_to_pack_capacity: 65536,
                progress_tracker_capacity: 256,
                pack_to_worker_capacity: 1024,
                worker_to_pack_capacity: 1024,
                pack_to_check_worker_capacity: 1024,
                check_worker_to_pack_capacity: 1024,
                pack_to_simulate_worker_capacity: 0,
                simulate_worker_to_pack_capacity: 0,
            },
            Duration::from_secs(1),
        );
        let Err(ClientHandshakeError::Rejected(reason)) = res else {
            panic!();
        };
        assert_eq!(reason, "Worker count; count=0");
    });

    client_handle.join().unwrap();
    server_handle.join().unwrap();
}

#[test]
fn reject_worker_count_high() {
    let ipc = NamedTempFile::new().unwrap();
    std::fs::remove_file(ipc.path()).unwrap();
    let mut server = Server::new(ipc.path()).unwrap();

    let server_handle = std::thread::spawn(move || {
        let res = server.accept();
        let Err(AgaveHandshakeError::WorkerCount(count)) = res else {
            panic!();
        };
        assert_eq!(count, 100);
    });
    let client_handle = std::thread::spawn(move || {
        let res = connect(
            ipc,
            ClientLogon {
                worker_count: 100,
                check_worker_count: 1,
                simulate_worker_count: 0,
                allocator_size: 1024 * 1024 * 1024,
                allocator_handles: 3,
                tpu_to_pack_capacity: 65536,
                progress_tracker_capacity: 256,
                pack_to_worker_capacity: 1024,
                worker_to_pack_capacity: 1024,
                pack_to_check_worker_capacity: 1024,
                check_worker_to_pack_capacity: 1024,
                pack_to_simulate_worker_capacity: 0,
                simulate_worker_to_pack_capacity: 0,
            },
            Duration::from_secs(1),
        );
        let Err(ClientHandshakeError::Rejected(reason)) = res else {
            panic!();
        };
        assert_eq!(reason, "Worker count; count=100");
    });

    client_handle.join().unwrap();
    server_handle.join().unwrap();
}

#[test]
fn accept_zero_check_workers() {
    let ipc = NamedTempFile::new().unwrap();
    std::fs::remove_file(ipc.path()).unwrap();
    let mut server = Server::new(ipc.path()).unwrap();

    let server_handle = std::thread::spawn(move || {
        let session = server.accept().unwrap();
        assert!(session.check_workers.is_empty());
    });
    let client_handle = std::thread::spawn(move || {
        let session = connect(
            ipc,
            ClientLogon {
                worker_count: 1,
                check_worker_count: 0,
                simulate_worker_count: 0,
                allocator_size: 1024 * 1024 * 1024,
                allocator_handles: 3,
                tpu_to_pack_capacity: 65536,
                progress_tracker_capacity: 256,
                pack_to_worker_capacity: 1024,
                worker_to_pack_capacity: 1024,
                pack_to_check_worker_capacity: usize::MAX,
                check_worker_to_pack_capacity: usize::MAX,
                pack_to_simulate_worker_capacity: 0,
                simulate_worker_to_pack_capacity: 0,
            },
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(session.workers.len(), 1);
        assert!(session.check_workers.is_none());
    });

    client_handle.join().unwrap();
    server_handle.join().unwrap();
}

#[test]
fn zero_check_workers_have_no_queue_files() {
    let logon = ClientLogon {
        worker_count: 1,
        check_worker_count: 0,
        simulate_worker_count: 0,
        allocator_size: 64 * 1024 * 1024,
        allocator_handles: 1,
        tpu_to_pack_capacity: 2,
        progress_tracker_capacity: 2,
        pack_to_worker_capacity: 2,
        worker_to_pack_capacity: 2,
        pack_to_check_worker_capacity: usize::MAX,
        check_worker_to_pack_capacity: usize::MAX,
        pack_to_simulate_worker_capacity: usize::MAX,
        simulate_worker_to_pack_capacity: usize::MAX,
    };
    let (agave, files) = Server::setup_session(logon).unwrap();
    assert!(agave.check_workers.is_empty());
    assert!(agave.simulate_workers.is_empty());
    assert_eq!(files.len(), 5);
    // SAFETY: Server setup initialized these files, and no client endpoints have been joined.
    let client = unsafe { crate::client::setup_session(&logon, files).unwrap() };
    assert!(client.check_workers.is_none());
    assert!(client.simulate_workers.is_none());
}

#[test]
fn simulate_workers_without_check_workers() {
    let logon = ClientLogon {
        worker_count: 1,
        simulate_worker_count: 2,
        allocator_size: 64 * 1024 * 1024,
        allocator_handles: 1,
        tpu_to_pack_capacity: 2,
        progress_tracker_capacity: 2,
        pack_to_worker_capacity: 2,
        worker_to_pack_capacity: 2,
        pack_to_simulate_worker_capacity: 2,
        simulate_worker_to_pack_capacity: 2,
        ..ClientLogon::default()
    };
    let (agave, files) = Server::setup_session(logon).unwrap();
    assert!(agave.check_workers.is_empty());
    assert_eq!(agave.simulate_workers.len(), 2);
    assert_eq!(files.len(), 7);
    // SAFETY: Server setup initialized these files, and no client endpoints have been joined.
    let client = unsafe { crate::client::setup_session(&logon, files).unwrap() };
    assert!(client.check_workers.is_none());
    assert!(client.simulate_workers.is_some());
}

#[test]
fn reject_check_worker_count_high() {
    let ipc = NamedTempFile::new().unwrap();
    std::fs::remove_file(ipc.path()).unwrap();
    let mut server = Server::new(ipc.path()).unwrap();

    let server_handle = std::thread::spawn(move || {
        let res = server.accept();
        let Err(AgaveHandshakeError::CheckWorkerCount(count)) = res else {
            panic!();
        };
        assert_eq!(count, 100);
    });
    let client_handle = std::thread::spawn(move || {
        let res = connect(
            ipc,
            ClientLogon {
                worker_count: 1,
                check_worker_count: 100,
                simulate_worker_count: 0,
                allocator_size: 1024 * 1024 * 1024,
                allocator_handles: 3,
                tpu_to_pack_capacity: 65536,
                progress_tracker_capacity: 256,
                pack_to_worker_capacity: 1024,
                worker_to_pack_capacity: 1024,
                pack_to_check_worker_capacity: 1024,
                check_worker_to_pack_capacity: 1024,
                pack_to_simulate_worker_capacity: 0,
                simulate_worker_to_pack_capacity: 0,
            },
            Duration::from_secs(1),
        );
        let Err(ClientHandshakeError::Rejected(reason)) = res else {
            panic!();
        };
        assert_eq!(reason, "Check worker count; count=100");
    });

    client_handle.join().unwrap();
    server_handle.join().unwrap();
}
