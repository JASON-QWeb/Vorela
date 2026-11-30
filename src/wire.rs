use crate::{
    config::now,
    session::Run,
    state::{App, lock},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    sync::watch,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
use uuid::Uuid;

pub mod queue;

pub enum Command {
    Signal(u8, Value),
    ChoreoAction(watch::Receiver<bool>, Value),
    Audio(Bytes),
    Line(String, u64),
    GiftAudio {
        id: Uuid,
        bytes: Bytes,
        last: Option<tokio::sync::oneshot::Sender<()>>,
    },
}
pub struct Packet {
    pub epoch: u64,
    pub cmd: Command,
}
type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
struct Link {
    ws: Ws,
    id: String,
    conn: String,
    seq: u64,
}
impl Link {
    async fn open(id: &str, key: &str) -> Result<Self> {
        let conn = Uuid::new_v4().to_string();
        let mut req =
            format!("wss://api.vidu.cn/live/v1/external-lives/{id}/stream?conn_id={conn}")
                .into_client_request()?;
        req.headers_mut()
            .insert("Authorization", format!("Token {key}").parse()?);
        let (ws, _) = timeout(Duration::from_secs(8), connect_async(req)).await??;
        Ok(Self {
            ws,
            id: id.to_owned(),
            conn,
            seq: 0,
        })
    }
    async fn write(&mut self, m: Message) -> Result<()> {
        timeout(Duration::from_secs(4), self.ws.send(m)).await??;
        Ok(())
    }
    async fn signal(&mut self, t: u8, p: Value) -> Result<()> {
        self.seq += 1;
        let msg =
            json!({"type":t,"live_id":self.id,"conn_id":self.conn,"seq_id":self.seq,"payload":p});
        self.write(Message::Text(msg.to_string().into())).await
    }
    async fn action(&mut self, app: &App, body: Value) -> Result<()> {
        self.signal(9, body).await?;
        lock(&app.view).metrics.actions_sent += 1;
        Ok(())
    }
    async fn hangup(&mut self) -> Result<()> {
        self.signal(5, json!({"hangup":{"hangup_reason":"client_hangup"}}))
            .await?;
        timeout(Duration::from_secs(2), self.ws.close(None)).await??;
        Ok(())
    }
    async fn clear_stale_audio(&mut self, epoch: &mut watch::Receiver<u64>) -> Result<()> {
        // A replacement socket subscribes after the old stream was interrupted.
        // The watch value survives reconnection even when changed() is already caught up.
        if *epoch.borrow_and_update() != 0 {
            self.signal(7, json!({})).await?;
        }
        Ok(())
    }
}
pub async fn request_end(id: &str, key: &str) -> Result<()> {
    let mut l = Link::open(id, key).await?;
    l.signal(1, json!({"conn_init":{"version":1}})).await?;
    l.hangup().await
}
pub fn text_msg(text: &str) -> Value {
    json!({"text_msg":{"msg_id":Uuid::new_v4().to_string(),"content":text,"timestamp":now()}})
}
enum Update {
    Ready,
    Retry,
    End,
    Other,
}
fn handle(app: &App, v: &Value) -> Result<Update> {
    let p = &v["payload"];
    match v["type"].as_u64() {
        Some(2) if p["conn_init_ack"]["success"] == true => Ok(Update::Ready),
        Some(2) if p["conn_init_ack"]["error_code"] == "NOT_READY" => Ok(Update::Retry),
        Some(2) if p["conn_init_ack"]["error_code"] == "LIVE_ENDED" => Ok(Update::End),
        Some(2) => bail!("Vidu 未接受会话初始化"),
        Some(6) => Ok(Update::End),
        Some(12) => {
            app.event(
                "云端",
                if p["prompt_operation_ack"]["success"] == true {
                    "参考图已接收，等待执行"
                } else {
                    "参考图请求被拒绝"
                },
            );
            Ok(Update::Other)
        }
        Some(103) => {
            app.event("云端", "Vidu 报告信令错误");
            Ok(Update::Other)
        }
        Some(104) => {
            let m = &p["msg"];
            let src = m["source"].as_str().unwrap_or("操作");
            let label = match src {
                "prompt_operation" => "参考图",
                "baseline_reset" => "姿态复位",
                "switch_avatar" => "形象切换",
                _ => "云端操作",
            };
            let state = if matches!(m["status"].as_str(), Some("preparing" | "running")) {
                "执行中"
            } else if m["success"] == true {
                "已完成"
            } else {
                "执行失败"
            };
            app.event("云端", format!("{label}{state}"));
            Ok(Update::Other)
        }
        _ => Ok(Update::Other),
    }
}
async fn incoming(l: &mut Link, app: &App, m: Message) -> Result<Update> {
    match m {
        Message::Text(s) => handle(app, &serde_json::from_str(&s)?),
        Message::Ping(_) => {
            timeout(Duration::from_secs(3), l.ws.flush()).await??;
            Ok(Update::Other)
        }
        Message::Close(Some(f)) if u16::from(f.code) == 4001 => Ok(Update::End),
        Message::Close(_) => bail!("云端关闭了信令连接"),
        _ => Ok(Update::Other),
    }
}
async fn packet(l: &mut Link, app: &App, run: &Run, p: Packet) -> Result<()> {
    match p.cmd {
        Command::GiftAudio { id, bytes, last } => {
            {
                let _media = crate::media::Media::lock(app);
                if *run.epoch.borrow() != p.epoch
                    || run.stop.is_cancelled()
                    || !crate::dance::gifts::start_frame(run, id)
                {
                    return Ok(());
                }
            }
            let n = bytes.len() as u64;
            if let Err(error) = l.write(Message::Binary(bytes)).await {
                crate::dance::gifts::retire_started(app, run);
                return Err(error);
            }
            // No await between the final successful write and retiring the line.
            if let Some(ack) = last
                && let Some(line) = crate::dance::gifts::complete(run, id)
            {
                app.event("舞后谢礼", line.text);
                let _ = ack.send(());
            }
            lock(&app.view).metrics.pcm_bytes += n;
        }
        Command::Signal(9, v) => l.action(app, v).await?,
        Command::ChoreoAction(enabled, v) => {
            // The receiver belongs to the enable interval that queued this action.
            // An Off/On cycle also invalidates a packet deferred during a dance.
            if !enabled.has_changed().unwrap_or(true) {
                l.action(app, v).await?;
            }
        }
        Command::Signal(t, v) => l.signal(t, v).await?,
        Command::Audio(b) => {
            let n = b.len() as u64;
            l.write(Message::Binary(b)).await?;
            lock(&app.view).metrics.pcm_bytes += n;
        }
        Command::Line(s, ms) => {
            if !s.is_empty() {
                l.signal(10, text_msg(&s)).await?;
            }
            let mut media = crate::media::Media::lock(app);
            if *run.epoch.borrow() != p.epoch || run.stop.is_cancelled() || app.is_dancing() {
                return Ok(());
            }
            lock(&app.view).set_subtitle(s, ms + 300);
            media.changed(&[crate::media::Part::Subtitle]);
        }
    }
    Ok(())
}
async fn send_on_air(l: &mut Link, app: &App, run: &Run, next: Packet) -> Result<Option<Packet>> {
    let _air = app.on_air.read().await;
    if next.epoch != *run.epoch.borrow() || run.stop.is_cancelled() {
        return Ok(None);
    }
    if app.is_dancing() {
        return Ok(Some(next));
    }
    packet(l, app, run, next).await?;
    Ok(None)
}

pub async fn serve(
    app: &App,
    run: &Arc<Run>,
    id: &str,
    key: &str,
    rx: &mut queue::Receiver,
) -> Result<()> {
    let link = tokio::select! {
        biased;
        _ = run.stop.cancelled() => return Ok(()),
        link = Link::open(id, key) => link?,
    };
    serve_link(link, app, run, rx).await
}

fn mark_ready(app: &App, run: &Run) -> bool {
    let _media = crate::media::Media::lock(app);
    if run.stop.is_cancelled() {
        return false;
    }
    let t = now();
    for last in [
        &run.last_activity_ms,
        &run.last_song_end_ms,
        &run.last_ambient_ms,
    ] {
        use std::sync::atomic::Ordering;
        let _ = last.compare_exchange(0, t, Ordering::SeqCst, Ordering::Relaxed);
    }
    app.phase("live", "云端会话已就绪");
    run.thanks_ready.notify_one();
    app.event("连线", "数字人信令已就绪");
    true
}

async fn serve_link(mut l: Link, app: &App, run: &Run, rx: &mut queue::Receiver) -> Result<()> {
    l.signal(1, json!({"conn_init":{"version":1}})).await?;
    let mut epoch = run.epoch.subscribe();
    let mut pending: Option<Packet> = None;
    let mut ready = false;
    let mut retry = None;
    let began = Instant::now();
    let mut last = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let dance_change = app.dance_changed.notified();
        tokio::select! {
            biased;
            _ = run.stop.cancelled() => {
                l.hangup().await?;
                return Ok(());
            }
            _ = epoch.changed() => {
                pending.take_if(|p| p.epoch != *epoch.borrow());
                if ready { l.signal(7, json!({})).await?; }
            }
            message = l.ws.next() => {
                let message = message.context("信令连接已断开")??;
                last = Instant::now();
                match incoming(&mut l, app, message).await? {
                    Update::Ready if !ready => {
                        l.clear_stale_audio(&mut epoch).await?;
                        ready = mark_ready(app, run);
                        retry = None;
                    }
                    Update::Retry => retry = Some(Instant::now() + Duration::from_secs(1)),
                    Update::End => return Ok(()),
                    Update::Ready | Update::Other => (),
                }
            }
            _ = tick.tick() => {
                ensure!(last.elapsed() < Duration::from_secs(22), "云端心跳超时");
                ensure!(ready || began.elapsed() < Duration::from_secs(75), "云端初始化超时");
                if retry.is_some_and(|time| Instant::now() >= time) {
                    retry = None;
                    l.signal(1, json!({"conn_init":{"version":1}})).await?;
                }
            }
            _ = dance_change => (),
            next = async {
                match pending.take() { Some(p) => Some(p), None => rx.recv().await }
            }, if ready && !app.is_dancing() => {
                pending = send_on_air(&mut l, app, run, next.context("会话控制通道已关闭")?).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[test]
    fn a_ready_ack_after_stop_cannot_publish_live() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let (run, _rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        crate::session::stop(&app)?;
        assert!(!mark_ready(&app, &run));
        let view = app.snapshot();
        assert_eq!(view.phase, "stopping");
        assert_eq!(view.events.len(), 1);
        Ok(())
    }

    async fn local_socket() -> Result<(Link, WebSocketStream<TcpStream>)> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let accept = async {
            let (stream, _) = listener.accept().await?;
            Ok::<_, anyhow::Error>(accept_async(stream).await?)
        };
        let connect = connect_async(format!("ws://{address}"));
        let (server, client) = tokio::join!(accept, connect);
        let server = server?;
        let link = Link {
            ws: client?.0,
            id: Uuid::new_v4().to_string(),
            conn: Uuid::new_v4().to_string(),
            seq: 0,
        };
        Ok((link, server))
    }

    #[tokio::test]
    async fn only_current_opted_in_wire_lines_are_published_to_stage() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let (run, _rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        app.phase("live", "");
        lock(&app.view).live_id = "session".into();
        let (mut link, _peer) = local_socket().await?;
        let mut events = app.stage_tx.subscribe();
        let line = |text: &str, epoch| Packet {
            epoch,
            cmd: Command::Line(text.into(), 4000),
        };
        send_on_air(&mut link, &app, &run, line("private", 0)).await?;
        let off = events.try_recv()?;
        assert_eq!(off["event"], "subtitle_state");
        assert_eq!(off["subtitle"], "");
        assert_eq!(off["subtitle_until"], 0);

        lock(&app.conf).subtitles = true;
        send_on_air(&mut link, &app, &run, line("on air", 0)).await?;
        let on = events.try_recv()?;
        assert_eq!(on["live_id"], "session");
        assert_eq!(on["subtitle"], "on air");
        assert_eq!(on["subtitle_until"], lock(&app.view).subtitle_until);
        assert!((1..=4300).contains(&on["subtitle_ttl_ms"].as_u64().unwrap()));
        crate::speech::interrupt(&app)?;
        let clear = events.try_recv()?;
        assert_eq!(clear["subtitle"], "");
        assert_eq!(clear["subtitle_until"], 0);
        assert!(clear["media_version"].as_u64() > on["media_version"].as_u64());
        // An in-flight signal may finish its socket write after the interrupt.
        packet(&mut link, &app, &run, line("stale", 0)).await?;
        assert!(events.try_recv().is_err());
        assert!(lock(&app.view).subtitle.is_empty());
        send_on_air(&mut link, &app, &run, line("", 1)).await?;
        assert_eq!(events.try_recv()?["subtitle_ttl_ms"], 0);
        Ok(())
    }

    #[tokio::test]
    async fn replacement_socket_sends_the_interrupt_missed_while_disconnected() -> Result<()> {
        let (mut link, mut server) = local_socket().await?;
        let (epoch, mut initial) = watch::channel(0);
        link.clear_stale_audio(&mut initial).await?;
        assert_eq!(link.seq, 0);

        epoch.send_modify(|value| *value += 1);
        let mut replacement = epoch.subscribe();
        assert!(!replacement.has_changed()?);
        link.clear_stale_audio(&mut replacement).await?;
        let frame = timeout(Duration::from_secs(2), server.next())
            .await?
            .unwrap()?;
        let signal: Value = serde_json::from_str(frame.to_text()?)?;
        assert_eq!(signal["type"], 7);
        assert_eq!(signal["seq_id"], 1);
        assert_eq!(signal["live_id"], link.id);
        assert_eq!(signal["conn_id"], link.conn);
        assert_eq!(signal["payload"], json!({}));
        Ok(())
    }
    async fn dance_stage(
        app: &App,
    ) -> Result<(String, Uuid, tokio::task::JoinHandle<std::io::Result<()>>)> {
        let id = Uuid::new_v4();
        crate::config::write_json(
            &app.dir.join("dances.json"),
            &json!([{"id":id,"title":"Dance","ext":"mp4","duration":3.0}]),
        )?;
        {
            let mut sc = lock(&app.screen);
            sc.seen = Some(Instant::now());
            sc.lease = "owning-stage-client".into();
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}/api/dances", listener.local_addr()?);
        let service = tokio::spawn(
            axum::serve(listener, crate::dance::routes().with_state(app.clone())).into_future(),
        );
        Ok((url, id, service))
    }

    async fn next_choreo(run: &Run, rx: &mut queue::Receiver) -> Result<Packet> {
        run.next_action
            .store(0, std::sync::atomic::Ordering::Relaxed);
        timeout(Duration::from_secs(2), rx.recv())
            .await?
            .context("worker stopped")
    }

    #[tokio::test]
    async fn a_dance_defers_manual_actions_and_audio_but_drops_disabled_choreography() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let (run, mut rx) = Run::new();
        let (url, id, service) = dance_stage(&app).await?;
        let (mut link, mut server) = local_socket().await?;
        *lock(&app.run) = Some(run.clone());
        app.phase("live", "");
        lock(&app.conf).actions = vec!["automatic".into()];
        crate::choreo::enable(&app, true)?;
        let worker = tokio::spawn(crate::choreo::worker(app.clone(), run.clone()));
        let first = next_choreo(&run, &mut rx.wire).await?;
        let second = next_choreo(&run, &mut rx.wire).await?;
        crate::session::signal(&app, 9, text_msg("manual"))?;
        run.wire
            .send(Packet {
                epoch: 0,
                cmd: Command::Audio(Bytes::from_static(b"pcm")),
            })
            .await?;
        app.http
            .post(format!("{url}/{id}"))
            .send()
            .await?
            .error_for_status()?;
        let first = send_on_air(&mut link, &app, &run, first).await?.unwrap();
        let mut deferred = vec![send_on_air(&mut link, &app, &run, second).await?.unwrap()];
        for _ in 0..2 {
            let packet = rx.wire.recv().await.unwrap();
            deferred.push(send_on_air(&mut link, &app, &run, packet).await?.unwrap());
        }
        assert!(
            timeout(Duration::from_millis(30), server.next())
                .await
                .is_err()
        );
        let playback = lock(&app.screen).dance.as_ref().unwrap().id;
        crate::choreo::enable(&app, false)?;
        app.http
            .post(format!("{url}/stop/{playback}"))
            .send()
            .await?
            .error_for_status()?;
        send_on_air(&mut link, &app, &run, first).await?;
        assert_eq!(link.seq, 0);
        crate::choreo::enable(&app, true)?;
        for p in deferred {
            assert!(send_on_air(&mut link, &app, &run, p).await?.is_none());
        }
        let action = timeout(Duration::from_secs(1), server.next())
            .await?
            .unwrap()?;
        let action: Value = serde_json::from_str(action.to_text()?)?;
        assert_eq!(action["type"], 9);
        assert_eq!(action["payload"]["text_msg"]["content"], "manual");
        assert_eq!(app.snapshot().metrics.actions_sent, 1);
        let audio = timeout(Duration::from_secs(1), server.next())
            .await?
            .unwrap()?;
        assert_eq!(audio.into_data().as_ref(), b"pcm");
        let fresh = next_choreo(&run, &mut rx.wire).await?;
        send_on_air(&mut link, &app, &run, fresh).await?;
        assert_eq!(app.snapshot().metrics.actions_sent, 2);
        worker.abort();
        service.abort();
        Ok(())
    }
    #[tokio::test]
    async fn interrupt_reclaims_every_wire_slot_before_dance_resumes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let (run, mut rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        let (url, id, http) = dance_stage(&app).await?;
        app.http
            .post(format!("{url}/{id}"))
            .send()
            .await?
            .error_for_status()?;
        let (link, mut peer) = local_socket().await?;
        let service = tokio::spawn({
            let (app, run) = (app.clone(), run.clone());
            async move { serve_link(link, &app, &run, &mut rx.wire).await }
        });
        let next_frame = |m: Message| -> Result<Value> { Ok(serde_json::from_str(m.to_text()?)?) };
        assert_eq!(next_frame(peer.next().await.unwrap()?)?["type"], 1);
        peer.send(Message::text(
            json!({"type":2,"payload":{"conn_init_ack":{"success":true}}}).to_string(),
        ))
        .await?;
        timeout(Duration::from_secs(1), async {
            while lock(&app.view).phase != "live" {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        for _ in 0..queue::CAPACITY {
            crate::session::signal(&app, 9, json!("old"))?;
        }
        assert!(crate::session::signal(&app, 9, json!("over capacity")).is_err());
        let blocked = run.wire.send(Packet {
            epoch: 0,
            cmd: Command::Audio(Bytes::from_static(b"old")),
        });
        tokio::pin!(blocked);
        assert!(futures_util::poll!(&mut blocked).is_pending());
        crate::speech::interrupt(&app)?;
        for n in 0..queue::CAPACITY {
            crate::session::signal(&app, 9, json!(n))?;
        }
        assert!(blocked.await.is_err());
        assert_eq!(next_frame(peer.next().await.unwrap()?)?["type"], 7);
        assert!(
            timeout(Duration::from_millis(30), peer.next())
                .await
                .is_err()
        );
        let playback = lock(&app.screen).dance.as_ref().unwrap().id;
        app.http
            .post(format!("{url}/stop/{playback}"))
            .send()
            .await?
            .error_for_status()?;
        for n in 0..queue::CAPACITY {
            let frame = next_frame(
                timeout(Duration::from_secs(1), peer.next())
                    .await?
                    .unwrap()?,
            )?;
            assert_eq!(frame["type"], 9);
            assert_eq!(frame["payload"], n);
        }
        peer.send(Message::text(r#"{"type":6}"#)).await?;
        timeout(Duration::from_secs(2), service).await???;
        http.abort();
        Ok(())
    }

    async fn buffered_thanks(
        app: &App,
        run: &Run,
        source_id: &str,
    ) -> Result<crate::dance::gifts::ThankLine> {
        app.phase("reconnecting", "");
        crate::audience::receive(
            app,
            serde_json::from_value(
                json!({"id":source_id,"kind":"gift","author":"小明","gift_name":"花"}),
            )?,
            "local",
        )?;
        app.phase("live", "");
        let crate::speech::Job::DanceThanks(line) = crate::dance::gifts::offer(app, run).await.job
        else {
            panic!("expected buffered gift");
        };
        Ok(line)
    }

    #[tokio::test]
    async fn reconnect_settles_gifts_at_real_pcm_frame_boundaries() -> Result<()> {
        for frames_sent in 0..=3 {
            let dir = tempfile::tempdir()?;
            let app = crate::state::Inner::new(dir.path().into())?;
            let (run, mut rx) = Run::new();
            *lock(&app.run) = Some(run.clone());
            let line = buffered_thanks(&app, &run, "gift").await?;
            let (mut link, mut peer) = local_socket().await?;
            let sender = tokio::spawn({
                let (app, run) = (app.clone(), run.clone());
                async move {
                    crate::speech::stream_thanks_pcm(
                        &app,
                        &run,
                        0,
                        &mut None,
                        vec![42; crate::audio::FRAME * 2 + 48].into(),
                        &line,
                    )
                    .await
                }
            });
            send_on_air(&mut link, &app, &run, rx.wire.recv().await.unwrap()).await?;
            assert!(peer.next().await.unwrap()?.is_text());
            for index in 0..frames_sent {
                send_on_air(&mut link, &app, &run, rx.wire.recv().await.unwrap()).await?;
                assert_eq!(
                    peer.next().await.unwrap()?.into_data().as_ref(),
                    vec![42; if index == 2 { 48 } else { crate::audio::FRAME }]
                );
            }
            crate::speech::reset_stream(&app, &run, &mut crate::media::Media::lock(&app));
            sender.abort();
            let _ = sender.await;
            assert_eq!(
                lock(&run.dance_gifts).pending(),
                u32::from(frames_sent == 0)
            );
            let events = &lock(&app.view).events;
            assert_eq!(
                events.iter().filter(|e| e.kind == "舞后谢礼").count(),
                usize::from(frames_sent != 0)
            );
            assert_eq!(
                events.iter().any(|e| e.text.contains("不再重播")),
                frames_sent == 1 || frames_sent == 2
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn failed_final_pcm_write_retires_only_the_uncertain_line() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = crate::state::Inner::new(dir.path().into())?;
        let (run, mut rx) = Run::new();
        *lock(&app.run) = Some(run.clone());
        let first = buffered_thanks(&app, &run, "one").await?;
        buffered_thanks(&app, &run, "two").await?;
        let (mut link, mut peer) = local_socket().await?;
        let first_id = first.id;
        let sender = tokio::spawn({
            let (app, run) = (app.clone(), run.clone());
            async move {
                crate::speech::stream_thanks_pcm(
                    &app,
                    &run,
                    0,
                    &mut None,
                    vec![1; 48].into(),
                    &first,
                )
                .await
            }
        });
        send_on_air(&mut link, &app, &run, rx.wire.recv().await.unwrap()).await?;
        assert!(peer.next().await.unwrap()?.is_text());
        link.ws.close(None).await?;
        assert!(
            send_on_air(&mut link, &app, &run, rx.wire.recv().await.unwrap())
                .await
                .is_err()
        );
        assert!(sender.await?.is_err());
        crate::speech::reset_stream(&app, &run, &mut crate::media::Media::lock(&app));
        assert_eq!(lock(&run.dance_gifts).pending(), 1);
        let crate::speech::Job::DanceThanks(second) =
            crate::dance::gifts::offer(&app, &run).await.job
        else {
            panic!()
        };
        assert_ne!(second.id, first_id);
        assert_eq!(
            lock(&app.view)
                .events
                .iter()
                .filter(|event| event.text.contains("不再重播"))
                .count(),
            1
        );
        Ok(())
    }
}
