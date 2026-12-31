use std::{fs::File, io::Read, net::SocketAddr, sync::Arc, time::Duration};

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionId, ConnectionStore, ErrorKind, Result, SecretStore,
    SecretValue,
};
use tokio::{net::TcpListener, task::JoinHandle};
use zeroize::Zeroizing;

use crate::{server, transport::failure};

pub struct LocalGateway {
    address: SocketAddr,
    token: Arc<SecretValue>,
    cancellation: Cancellation,
    task: Option<JoinHandle<Result<()>>>,
}

impl LocalGateway {
    pub async fn bind<S: SecretStore + 'static>(
        connections: Arc<FileConnectionStore<S>>,
        connection_id: ConnectionId,
        timeout: Duration,
    ) -> Result<Self> {
        if timeout.is_zero() || tokio::time::Instant::now().checked_add(timeout).is_none() {
            return Err(AccordError::invalid("Invalid gateway request timeout"));
        }
        if connections.get(&connection_id)?.is_none() {
            return Err(AccordError {
                kind: ErrorKind::NotFound,
                message: "Connection not found".to_owned(),
            });
        }
        let mut random = Zeroizing::new([0_u8; 32]);
        File::open("/dev/urandom")
            .and_then(|mut source| source.read_exact(random.as_mut()))
            .map_err(|_| failure("Cannot generate private gateway token"))?;
        let token = Arc::new(SecretValue::from_bytes(
            random
                .iter()
                .flat_map(|byte| format!("{byte:02x}").into_bytes())
                .collect(),
        )?);
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| failure("Cannot bind loopback gateway"))?;
        let address = listener
            .local_addr()
            .map_err(|_| failure("Cannot read loopback address"))?;
        let cancellation = Cancellation::default();
        let state =
            server::State::new(connections, connection_id, token.clone(), address, timeout)?;
        let task = tokio::spawn(server::serve(
            listener,
            Arc::new(state),
            cancellation.clone(),
        ));
        Ok(Self {
            address,
            token,
            cancellation,
            task: Some(task),
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn process_token(&self) -> &SecretValue {
        &self.token
    }

    pub async fn shutdown(mut self) -> Result<()> {
        self.cancellation.cancel();
        if let Some(task) = self.task.take() {
            task.await.map_err(|_| failure("Gateway task failed"))??;
        }
        Ok(())
    }
}

impl Drop for LocalGateway {
    fn drop(&mut self) {
        self.cancellation.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
