use super::*;
use crate::douyin::{Outcome, live::tests::receive_test_frames, proto};
use futures_util::{SinkExt, StreamExt, poll};
use prost::Message as _;
use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream};
use tokio::time::{advance, sleep_until, timeout};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::Role},
};

type Socket = WebSocketStream<DuplexStream>;
type Peer = WebSocketStream<BufReader<DuplexStream>>;
const ACK_EXT_LEN: usize = 512;

fn room_app(dir: &std::path::Path) -> anyhow::Result<App> {
    let app = crate::state::Inner::new(dir.into())?;
    let mut config = app.config();
    config.live_platform = "douyin".into();
    config.douyin_room = "123".into();
    app.set_config(config);
    Ok(app)
}

async fn socket_pair(capacity: usize) -> (Socket, Peer) {
    let (client, server) = tokio::io::duplex(capacity);
    (
        Socket::from_raw_socket(client, Role::Client, None).await,
        Peer::from_raw_socket(BufReader::new(server), Role::Server, None).await,
    )
}

fn frame(response: proto::Response) -> Message {
    Message::binary(
        proto::PushFrame {
            payload_type: "msg".into(),
            payload: response.encode_to_vec(),
            ..Default::default()
        }
        .encode_to_vec(),
    )
}

fn gift_response(id: u64, count: u64, end: bool) -> proto::Response {
    let gift = proto::GiftMessage {
        repeat_count: count,
        repeat_end: i32::from(end),
        user: Some(proto::User {
            nickname: "viewer".into(),
            ..Default::default()
        }),
        gift: Some(proto::GiftStruct {
            name: "Rose".into(),
        }),
        ..Default::default()
    };
    proto::Response {
        messages: vec![proto::Message {
            method: "WebcastGiftMessage".into(),
            payload: gift.encode_to_vec(),
            msg_id: id,
        }],
        ..Default::default()
    }
}

async fn wait_for_blocked_write(
    peer: &mut Peer,
    ack_request: Option<proto::Response>,
    receive: impl Future<Output = Outcome>,
) -> anyhow::Result<()> {
    let observe = async {
        if let Some(response) = ack_request {
            let heartbeat = peer.next().await.unwrap()?;
            assert_eq!(heartbeat.into_data(), proto::PushFrame::heartbeat());
            peer.send(frame(proto::Response {
                need_ack: true,
                internal_ext: "x".repeat(ACK_EXT_LEN),
                ..response
            }))
            .await?;
        }
        // Peek at the partial frame so the peer can finish reading it once backpressure is lifted.
        assert_eq!(peer.get_mut().fill_buf().await?.first(), Some(&0x82));
        anyhow::Ok(())
    };
    tokio::select! {
        result = timeout(Duration::from_secs(1), observe) => result?,
        _ = receive => panic!("connection ended before the write blocked"),
    }
}

#[tokio::test(start_paused = true)]
async fn blocked_ack_and_heartbeat_writes_flush_idle_combos_and_compact_expired_credit()
-> anyhow::Result<()> {
    // One byte stalls the heartbeat. Sixteen lets it through but stalls the larger ACK.
    for (ack_request, capacity) in [(Some(proto::Response::default()), 16), (None, 1)] {
        let dir = tempfile::tempdir()?;
        let app = room_app(dir.path())?;
        let mut combos = Combos::default();
        let start = Instant::now();
        feed_updates(&mut combos, 1..=65, start);
        let group = combos.digest(combos.open.keys().next().unwrap());
        let idle = start + COMBO_IDLE;
        let (socket, mut peer) = socket_pair(capacity).await;
        let mut receive = Box::pin(receive_test_frames(&app, socket, &mut combos));
        wait_for_blocked_write(&mut peer, ack_request, &mut receive).await?;

        let check_deadlines = async {
            let tick = Duration::from_millis(1);
            sleep_until(idle - tick).await;
            assert!(event_texts(&app).is_empty());
            sleep_until(idle + tick).await;
            assert_eq!(event_texts(&app), ["viewer · Rose×65"]);
            sleep_until(idle + ANONYMOUS_GRACE + tick).await;
        };
        tokio::select! {
            // Inspect first on each check so only the receiver's own timer can service the deadline.
            biased;
            _ = check_deadlines => (),
            _ = &mut receive => panic!("connection ended during a blocked write"),
        }
        // Inspect before releasing backpressure or running disconnect cleanup.
        drop(receive);
        assert!(combos.active.is_empty());
        assert!(combos.next_due.is_none());
        let settled = &combos.credited[&group];
        assert_eq!(settled.total, 65);
        assert_wire_ids(&combos, &settled.wire_ids, 2..=65);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_overdue_combo_and_a_ready_terminal_frame_are_both_credited() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = room_app(dir.path())?;
    let mut combos = Combos::default();
    let (socket, mut peer) = socket_pair(1024).await;
    let mut receive = Box::pin(receive_test_frames(&app, socket, &mut combos));
    peer.send(frame(gift_response(1, 3, false))).await?;
    assert!(poll!(&mut receive).is_pending());
    assert!(event_texts(&app).is_empty());
    // Poll the receiver only after both the idle timer and the terminal frame are ready.
    advance(COMBO_IDLE + Duration::from_millis(1)).await;
    peer.send(frame(gift_response(2, 1, true))).await?;
    assert!(poll!(&mut receive).is_pending());
    assert_eq!(event_texts(&app), ["viewer · Rose×3", "viewer · Rose"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_terminal_gift_is_credited_when_its_ack_stalls_beyond_grace() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = room_app(dir.path())?;
    let mut combos = Combos::default();
    let (socket, mut peer) = socket_pair(128).await;
    let mut receive = Box::pin(receive_test_frames(&app, socket, &mut combos));
    peer.send(frame(gift_response(1, 3, false))).await?;
    assert!(poll!(&mut receive).is_pending());
    advance(COMBO_IDLE).await;
    assert!(poll!(&mut receive).is_pending());
    assert_eq!(event_texts(&app), ["viewer · Rose×3"]);

    wait_for_blocked_write(&mut peer, Some(gift_response(2, 5, true)), &mut receive).await?;
    advance(ANONYMOUS_GRACE + Duration::from_secs(1)).await;
    assert!(poll!(&mut receive).is_pending());
    let expected = ["viewer · Rose×3", "viewer · Rose×2"];
    assert_eq!(event_texts(&app), expected);
    let ack = tokio::select! {
        message = timeout(Duration::from_secs(1), peer.next()) => message?.unwrap()?,
        _ = &mut receive => panic!("connection ended before the ACK was sent"),
    };
    assert_eq!(
        ack.into_data(),
        proto::PushFrame::ack(0, &"x".repeat(ACK_EXT_LEN))
    );
    assert!(poll!(&mut receive).is_pending());
    assert_eq!(event_texts(&app), expected);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_room_change_preserves_the_terminal_gift_in_a_blocked_ack_frame() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = room_app(dir.path())?;
    let mut combos = Combos::default();
    let (socket, mut peer) = socket_pair(128).await;
    let mut receive = Box::pin(receive_test_frames(&app, socket, &mut combos));
    peer.send(frame(gift_response(1, 3, false))).await?;
    assert!(poll!(&mut receive).is_pending());
    wait_for_blocked_write(&mut peer, Some(gift_response(2, 5, true)), &mut receive).await?;
    let mut config = app.config();
    config.douyin_room = "456".into();
    app.set_config(config);
    assert!(matches!(
        poll!(&mut receive),
        std::task::Poll::Ready(Outcome::Changed)
    ));
    assert_eq!(event_texts(&app), ["viewer · Rose×5"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_live_end_delivers_events_in_wire_order_before_its_final_ack() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let app = room_app(dir.path())?;
    let mut combos = Combos::default();
    let (socket, mut peer) = socket_pair(128).await;
    let mut receive = Box::pin(receive_test_frames(&app, socket, &mut combos));
    let mut response = gift_response(1, 3, false);
    response.messages.extend(gift_response(2, 5, true).messages);
    response.messages.extend(gift_response(3, 1, true).messages);
    response.messages.push(proto::Message {
        method: "WebcastControlMessage".into(),
        payload: proto::ControlMessage { action: 3 }.encode_to_vec(),
        msg_id: 4,
    });
    wait_for_blocked_write(&mut peer, Some(response), &mut receive).await?;
    assert_eq!(event_texts(&app), ["viewer · Rose×5", "viewer · Rose"]);
    let (outcome, ack) = tokio::join!(receive, peer.next());
    assert!(matches!(outcome, Outcome::Offline(_)));
    assert_eq!(
        ack.unwrap()?.into_data(),
        proto::PushFrame::ack(0, &"x".repeat(ACK_EXT_LEN))
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn blocked_writes_time_out_seventy_seconds_after_the_last_read() -> anyhow::Result<()> {
    for last_frame in [
        None, // The ACK request itself is the last incoming frame.
        Some(Message::Ping(Default::default())),
        Some(Message::Pong(Default::default())),
        Some(Message::text("hi")),
        Some(Message::Binary(Default::default())),
    ] {
        let dir = tempfile::tempdir()?;
        let app = room_app(dir.path())?;
        let mut combos = Combos::default();
        let (socket, mut peer) = socket_pair(16).await;
        let mut receive = Box::pin(receive_test_frames(&app, socket, &mut combos));
        assert!(poll!(&mut receive).is_pending());
        advance(Duration::from_secs(5)).await;
        let deadline = Instant::now() + Duration::from_secs(70);
        if let Some(frame) = last_frame {
            // Leave the initial heartbeat in the pipe. The next heartbeat cannot fit.
            peer.send(frame).await?;
            assert!(poll!(&mut receive).is_pending());
            advance(Duration::from_secs(10)).await;
            assert!(poll!(&mut receive).is_pending());
        } else {
            wait_for_blocked_write(&mut peer, Some(proto::Response::default()), &mut receive)
                .await?;
        }
        sleep_until(deadline - Duration::from_millis(1)).await;
        assert!(poll!(&mut receive).is_pending());
        let outcome = timeout(Duration::from_secs(1), &mut receive).await?;
        assert!(matches!(outcome, Outcome::Lost(reason) if reason == "弹幕连接 70 秒没有数据"));
        assert_eq!(Instant::now(), deadline);
    }
    Ok(())
}
