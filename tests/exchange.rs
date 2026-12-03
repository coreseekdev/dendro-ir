use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::fault::RetryPolicy;
use dendro_ir::exchange::{
    ExchangeClient, ExchangeHub, ExchangeKey, ExchangeTransport, TcpExchangeServer,
    TcpExchangeTransport,
};
use dendro_ir::scalar::Value;
use dendro_ir::vm::Chunk;

fn key() -> ExchangeKey {
    ExchangeKey::new(0, 1, 1, 0)
}

fn chunk(value: i64) -> Chunk {
    Chunk::new(vec![
        vec![Value::Int(value), Value::Int(value + 1)],
        vec![
            Value::Text(format!("v{value}")),
            Value::Text(format!("v{}", value + 1)),
        ],
    ])
    .unwrap()
}

#[test]
fn arrow_ipc_roundtrip() {
    let hub_key = key();
    let mut hub = ExchangeHub::new();
    let arrow = ArrowChunk::from_value_chunk(&chunk(10)).unwrap();
    let bytes = hub.send(hub_key, &arrow).unwrap();
    assert!(bytes > 0);
    assert_eq!(hub.pending(hub_key), 1);
    let received = hub.recv(hub_key).unwrap().unwrap();
    assert_eq!(received.to_value_chunk().unwrap(), chunk(10));
    assert!(hub.recv(hub_key).unwrap().is_none());
    assert!(hub.is_empty());
}

#[test]
fn exchange_preserves_fifo_order() {
    let hub_key = key();
    let mut hub = ExchangeHub::new();
    hub.send(hub_key, &ArrowChunk::from_value_chunk(&chunk(1)).unwrap())
        .unwrap();
    hub.send(hub_key, &ArrowChunk::from_value_chunk(&chunk(2)).unwrap())
        .unwrap();
    assert_eq!(hub.pending(hub_key), 2);
    assert_eq!(
        hub.recv(hub_key)
            .unwrap()
            .unwrap()
            .to_value_chunk()
            .unwrap(),
        chunk(1)
    );
    assert_eq!(
        hub.recv(hub_key)
            .unwrap()
            .unwrap()
            .to_value_chunk()
            .unwrap(),
        chunk(2)
    );
}

struct FlakyTransport {
    hub: ExchangeHub,
    failures: usize,
}

impl ExchangeTransport for FlakyTransport {
    fn send(&mut self, key: ExchangeKey, chunk: &ArrowChunk) -> Result<usize, String> {
        if self.failures > 0 {
            self.failures -= 1;
            return Err("transient send failure".to_string());
        }
        self.hub.send(key, chunk)
    }

    fn recv(&mut self, key: ExchangeKey) -> Result<Option<ArrowChunk>, String> {
        self.hub.recv(key)
    }
}

#[test]
fn client_retries_and_cancels() {
    let hub_key = key();
    let mut client = ExchangeClient::new(
        FlakyTransport {
            hub: ExchangeHub::new(),
            failures: 2,
        },
        3,
    );
    let arrow = ArrowChunk::from_value_chunk(&chunk(7)).unwrap();
    assert!(client.send(hub_key, &arrow).is_ok());
    assert!(client.recv(hub_key).unwrap().is_some());

    client.cancel();
    assert!(client.is_cancelled());
    assert!(client.send(hub_key, &arrow).is_err());
}

#[test]
fn client_honors_the_shared_retry_policy() {
    let arrow = ArrowChunk::from_value_chunk(&chunk(7)).unwrap();
    let mut too_few = ExchangeClient::new(
        FlakyTransport {
            hub: ExchangeHub::new(),
            failures: 2,
        },
        1,
    )
    .with_retry_policy(RetryPolicy::new(2, 0));
    let error = too_few.send(key(), &arrow).expect_err("budget exhausted");
    assert!(error.contains("transient"), "{error}");

    let mut enough = ExchangeClient::new(
        FlakyTransport {
            hub: ExchangeHub::new(),
            failures: 2,
        },
        1,
    )
    .with_retry_policy(RetryPolicy::new(3, 0));
    assert!(enough.send(key(), &arrow).is_ok());
}

#[test]
fn tcp_exchange_roundtrip() {
    let server = TcpExchangeServer::start().unwrap();
    let mut transport = TcpExchangeTransport::new(server.addr());
    let hub_key = key();
    let arrow = ArrowChunk::from_value_chunk(&chunk(9)).unwrap();
    let bytes = transport.send(hub_key, &arrow).unwrap();
    assert!(bytes > 0);
    let received = transport.recv(hub_key).unwrap().unwrap();
    assert_eq!(received.to_value_chunk().unwrap(), chunk(9));
    assert!(transport.recv(hub_key).unwrap().is_none());
}
#[test]
fn client_applies_backpressure() {
    let hub = ExchangeHub::new();
    let mut transport = ExchangeClient::new(hub, 1).with_max_in_flight(1);
    let key = key();
    let arrow = ArrowChunk::from_value_chunk(&chunk(4)).unwrap();
    transport.send(key, &arrow).unwrap();
    assert_eq!(transport.in_flight(), 1);
    let error = transport
        .send(key, &arrow)
        .expect_err("second send must be rejected");
    assert!(error.contains("backpressure"), "{error}");
    assert!(transport.recv(key).unwrap().is_some());
    assert_eq!(transport.in_flight(), 0);
    transport.send(key, &arrow).unwrap();
}


#[test]
fn client_checkpoint_and_resume() {
    let hub = ExchangeHub::new();
    let mut client = ExchangeClient::new(hub, 1);
    let key = key();
    let arrow = ArrowChunk::from_value_chunk(&chunk(6)).unwrap();
    client.send(key, &arrow).unwrap();
    let checkpoint = client.checkpoint();
    assert_eq!(checkpoint.epoch, 1);
    assert_eq!(checkpoint.in_flight, 1);

    client.recv(key).unwrap();
    assert_eq!(client.in_flight(), 0);

    let hub = ExchangeHub::new();
    let mut resumed = ExchangeClient::new(hub, 1);
    resumed.resume(&checkpoint);
    assert_eq!(resumed.in_flight(), 1);
    resumed.send(key, &arrow).unwrap();
    assert_eq!(resumed.checkpoint().epoch, 2);
}

