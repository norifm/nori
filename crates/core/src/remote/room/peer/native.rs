//! One ordered, reliable data channel. No audio codec, media tracks or TURN server.
//! A current-thread runtime lives exactly as long as this active peer.
use super::{Event, FRAME};
use futures_channel::mpsc::Sender;
use tokio::sync::mpsc;
use webrtc::{
    api::APIBuilder,
    data_channel::data_channel_init::RTCDataChannelInit,
    ice_transport::ice_server::RTCIceServer,
    peer_connection::{configuration::RTCConfiguration, sdp::session_description::RTCSessionDescription},
};

enum Command {
    Answer(String),
    Send(Vec<u8>),
}

pub(super) struct Link(mpsc::Sender<Command>);

impl Link {
    pub fn start(offer: Option<String>, mut events: Sender<Event>, stun: &str) -> Option<Self> {
        let (tx, mut rx) = mpsc::channel(2);
        let stun = stun.to_owned();
        std::thread::Builder::new().name("jam-peer".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            rt.block_on(async {
                let servers = if stun.is_empty() { vec![] } else { vec![RTCIceServer { urls: vec![stun], ..Default::default() }] };
                let api = APIBuilder::new().build();
                let Ok(pc) = api.new_peer_connection(RTCConfiguration { ice_servers: servers, ..Default::default() }).await else { return };
                let work = async {
                    let channel = pc.create_data_channel("nori", Some(RTCDataChannelInit { negotiated: Some(0), ..Default::default() })).await.ok()?;
                    let mut opened = events.clone();
                    channel.on_open(Box::new(move || {
                        let _ = opened.try_send(Event::Ready);
                        Box::pin(async {})
                    }));
                    let mut closed = events.clone();
                    channel.on_close(Box::new(move || {
                        closed.close_channel();
                        Box::pin(async {})
                    }));
                    let mut incoming = events.clone();
                    channel.on_message(Box::new(move |message| {
                        if message.data.len() > FRAME || incoming.try_send(Event::Data(message.data.to_vec())).is_err() {
                            incoming.close_channel();
                        }
                        Box::pin(async {})
                    }));
                    let desc = if let Some(sdp) = offer {
                        pc.set_remote_description(RTCSessionDescription::offer(sdp).ok()?).await.ok()?;
                        pc.create_answer(None).await.ok()?
                    } else {
                        pc.create_offer(None).await.ok()?
                    };
                    let mut gathered = pc.gathering_complete_promise().await;
                    pc.set_local_description(desc).await.ok()?;
                    // A blocked STUN service must not prevent a host-candidate connection.
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), gathered.recv()).await;
                    events.try_send(Event::Description(pc.local_description().await?.sdp)).ok()?;
                    while let Some(command) = rx.recv().await {
                        match command {
                            Command::Answer(sdp) => pc.set_remote_description(RTCSessionDescription::answer(sdp).ok()?).await.ok()?,
                            Command::Send(bytes) => {
                                if channel.buffered_amount().await > super::PART * 2 { return None }
                                for part in bytes.chunks(FRAME) {
                                    channel.send(&part.to_vec().into()).await.ok()?;
                                }
                            }
                        }
                    }
                    Some(())
                };
                work.await;
                let _ = pc.close().await;
            });
        }).ok()?;
        Some(Self(tx))
    }

    pub fn answer(&self, sdp: String) -> Option<()> {
        self.0.try_send(Command::Answer(sdp)).ok()
    }

    pub fn send(&self, bytes: Vec<u8>) -> Option<()> {
        self.0.try_send(Command::Send(bytes)).ok()
    }
}
