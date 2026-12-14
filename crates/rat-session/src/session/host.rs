use super::*;
use crate::config::{AudioCodec, Encryption, HostConfig, VideoCodec};

pub(super) fn all_input() -> Permissions {
    Permissions {
        keyboard: true,
        mouse: true,
        touchpad: true,
        touchscreen: true,
        usb: true,
        microphone: true,
        privacy: true,
    }
}
pub(super) fn capabilities<V: VideoCodecBackend, A: AudioCodecBackend, S: Security>(
    input: Permissions,
) -> Result<Capabilities> {
    use crate::codec::{AudioDecoder, AudioEncoder, VideoDecoder, VideoEncoder};
    let video_codecs: Vec<_> = [VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::PyroWave]
        .into_iter()
        .filter(|c| V::supports(*c))
        .collect();
    let audio_codecs: Vec<_> = [AudioCodec::PcmS16Le, AudioCodec::Opus]
        .into_iter()
        .filter(|c| A::supports(*c))
        .collect();
    if video_codecs
        .iter()
        .any(|c| !V::Encoder::supports(*c) || !V::Decoder::supports(*c))
        || audio_codecs
            .iter()
            .any(|c| !A::Encoder::supports(*c) || !A::Decoder::supports(*c))
    {
        return Err(Error::Config(
            "backend declares inconsistent associated codec types".into(),
        ));
    }
    let capabilities = Capabilities {
        version: VERSION,
        transport: Default::default(),
        video_codecs,
        audio_codecs,
        encryption_modes: [Encryption::Chacha20Poly1305]
            .into_iter()
            .filter(|m| S::supports(*m))
            .collect(),
        input,
    };
    capabilities.validate()?;
    Ok(capabilities)
}

/// Host registers implementations and credentials, without choosing stream parameters.
pub struct HostBuilder<V = MissingBackend, A = MissingBackend, S = MissingBackend> {
    config: HostConfig,
    stream: transport::StreamConfig,
    video: V,
    audio: A,
    authentication: S,
    input: Permissions,
    policies: Vec<(crate::security::TokenId, Permissions)>,
}
impl HostBuilder {
    pub fn new(config: HostConfig) -> Self {
        Self {
            config,
            stream: Default::default(),
            video: MissingBackend,
            audio: MissingBackend,
            authentication: MissingBackend,
            input: all_input(),
            policies: Vec::new(),
        }
    }
}
impl<A, S> HostBuilder<MissingBackend, A, S> {
    pub fn video<V: VideoCodecBackend>(self, video: V) -> HostBuilder<V, A, S> {
        HostBuilder {
            config: self.config,
            stream: self.stream,
            video,
            audio: self.audio,
            authentication: self.authentication,
            input: self.input,
            policies: self.policies,
        }
    }
}
impl<V, S> HostBuilder<V, MissingBackend, S> {
    pub fn audio<A: AudioCodecBackend>(self, audio: A) -> HostBuilder<V, A, S> {
        HostBuilder {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio,
            authentication: self.authentication,
            input: self.input,
            policies: self.policies,
        }
    }
}
impl<V, A> HostBuilder<V, A, MissingBackend> {
    pub fn tokens<S: Security>(
        self,
        entries: Vec<Token<S>>,
    ) -> Result<HostBuilder<V, A, Tokens<S>>> {
        let authentication = Tokens::new(entries)?;
        let policies = authentication.policies();
        Ok(HostBuilder {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio: self.audio,
            authentication,
            input: self.input,
            policies,
        })
    }
    /// Configure one default credential with the host policy as its ceiling.
    pub fn authentication<S: Security>(self, authentication: S) -> HostBuilder<V, A, S> {
        HostBuilder {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio: self.audio,
            authentication,
            input: self.input,
            policies: self.policies,
        }
    }
}
impl<V, A, S> HostBuilder<V, A, S> {
    /// Limit algorithms/RS sizes the controller may select for this session.
    pub fn transport_capabilities(mut self, capabilities: TransportCapabilities) -> Self {
        self.stream.transport_capabilities = capabilities;
        self
    }
    /// Legacy transport settings; negotiated controller policy takes precedence.
    pub fn stream_config(mut self, stream: transport::StreamConfig) -> Self {
        self.stream = stream;
        self
    }

    /// Describe actual platform support; unsupported requests are rejected, never intersected.
    pub fn input_capabilities(mut self, input: Permissions) -> Self {
        self.input = input;
        self
    }
}
pub struct PreparedHost<V: VideoCodecBackend, A: AudioCodecBackend, S: Security> {
    config: HostConfig,
    stream: transport::StreamConfig,
    video: V,
    audio: A,
    authentication: S,
    capabilities: Capabilities,
    policies: Vec<(crate::security::TokenId, Permissions)>,
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security> HostBuilder<V, A, S> {
    pub fn build(self) -> Result<PreparedHost<V, A, S>> {
        self.config.validate()?;
        self.stream.validate()?;
        let mut capabilities =
            capabilities::<V, A, S>(self.config.permissions.intersect(self.input))?;
        capabilities.transport = self.stream.transport_capabilities;
        capabilities.validate()?;
        Ok(PreparedHost {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio: self.audio,
            authentication: self.authentication,
            capabilities,
            policies: self.policies,
        })
    }
    /// Bind one persistent UDP endpoint with inline receive callbacks and concurrent sessions.
    pub async fn bind_callback<U: UdpSocket>(
        self,
        limits: ListenerLimits,
    ) -> Result<CallbackListener<V, A, S, U>> {
        self.build()?.bind_callback::<U>(limits).await
    }
    pub async fn bind<U: UdpSocket>(self) -> Result<SessionListener<V, A, S, U>> {
        self.build()?.bind::<U>().await
    }
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security> PreparedHost<V, A, S> {
    pub fn config(&self) -> &HostConfig {
        &self.config
    }
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    /// Bind one persistent UDP endpoint with inline receive callbacks and concurrent sessions.
    pub async fn bind_callback<U: UdpSocket>(
        self,
        limits: ListenerLimits,
    ) -> Result<CallbackListener<V, A, S, U>> {
        CallbackListener::bind(
            self.config.bind,
            self.video,
            self.audio,
            self.authentication,
            self.capabilities,
            self.policies,
            (limits, self.stream),
        )
        .await
    }
    pub async fn bind<U: UdpSocket>(self) -> Result<SessionListener<V, A, S, U>> {
        Ok(SessionListener {
            listener: Listener::<U>::bind(self.config.bind).await?,
            stream: self.stream,
            video: self.video,
            audio: self.audio,
            security: self.authentication,
            capabilities: self.capabilities,
            policies: self.policies,
        })
    }
}
