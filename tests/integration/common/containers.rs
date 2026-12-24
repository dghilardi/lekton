//! One set of Docker services per integration test process. Only their addresses
//! cross runtime boundaries. Each test creates its own clients and data.

use std::io::Write;
use std::sync::{mpsc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use testcontainers::bollard::{
    errors::Error as DockerError, query_parameters::RemoveContainerOptionsBuilder,
};
use testcontainers::core::{
    client::docker_client_instance,
    error::{ClientError, TestcontainersError},
    Mount,
};
use testcontainers::{runners::AsyncRunner, ContainerAsync, ContainerRequest, Image, ImageExt};
use testcontainers_modules::{meilisearch::Meilisearch, minio::MinIO, mongo::Mongo};
use tokio::sync::oneshot;

pub(super) struct Endpoints {
    pub mongo: String,
    pub minio: String,
    pub meili: String,
}

struct Owner {
    shutdown: oneshot::Sender<()>,
    thread: thread::JoinHandle<()>,
}

static OWNER: Mutex<Option<Owner>> = Mutex::new(None);

// libtest returns normally even when a test panics, but statics are never
// dropped. Wake the owner and wait for Docker before the process exits.
extern "C" fn cleanup() {
    if let Some(owner) = OWNER.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = owner.shutdown.send(());
        let _ = owner.thread.join();
    }
}

pub(super) static ENDPOINTS: LazyLock<Endpoints> = LazyLock::new(|| {
    // SAFETY: cleanup has the C ABI, lives for the process lifetime, and
    // only consumes the owner installed below. No test accesses OWNER.
    assert_eq!(unsafe { libc::atexit(cleanup) }, 0);
    let (ready, endpoints) = mpsc::sync_channel(1);
    let (shutdown, stop) = oneshot::channel();
    let thread = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(ready, stop));
    });
    let Ok(endpoints) = endpoints.recv() else {
        if let Err(panic) = thread.join() {
            std::panic::resume_unwind(panic);
        }
        panic!("container owner exited during startup");
    };
    *OWNER.lock().unwrap() = Some(Owner { shutdown, thread });
    endpoints
});

async fn start<I: Image>(
    request: ContainerRequest<I>,
) -> Result<ContainerAsync<I>, TestcontainersError> {
    let name = super::unique_name();
    // A whole suite keeps hundreds of databases and indexes open. MongoDB
    // exhausts Docker's common 1024-descriptor soft limit halfway through.
    let result = request
        .with_container_name(&name)
        .with_ulimit("nofile", 65536, Some(65536))
        .start()
        .await;
    if let Err(error) = &result {
        // Docker can complete a timed-out create much later. A failed start
        // can also leave a container without a ContainerAsync to drop.
        let late_create = match error {
            TestcontainersError::Client(ClientError::CreateContainer(
                DockerError::RequestTimeoutError,
            )) => true,
            // The name might belong to someone else if Docker refused creation.
            TestcontainersError::Client(ClientError::CreateContainer(_)) => return result,
            _ => false,
        };
        let cleanup = remove_after_failed_start(&name, late_create);
        if !matches!(
            tokio::time::timeout(Duration::from_secs(180), cleanup).await,
            Ok(Ok(()))
        ) {
            eprintln!("Could not confirm removal of {name} after {error}");
        }
    }
    result
}

async fn remove_after_failed_start(name: &str, late_create: bool) -> Result<(), ClientError> {
    // A failed start can leave a stale ID in testcontainers' private signal
    // watchdog. Cleanup here must work independently of signal handling.
    let docker = docker_client_instance().await?;
    let options = RemoveContainerOptionsBuilder::new()
        .force(true)
        .v(true)
        .build();
    loop {
        match docker.remove_container(name, Some(options.clone())).await {
            Err(DockerError::DockerResponseServerError {
                status_code: 404, ..
            }) if !late_create => return Ok(()),
            Err(DockerError::RequestTimeoutError)
            | Err(DockerError::DockerResponseServerError {
                status_code: 404, ..
            }) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(()) => return Ok(()),
            Err(error) => return Err(ClientError::RemoveContainer(error)),
        }
    }
}

async fn run(ready: mpsc::SyncSender<Endpoints>, stop: oneshot::Receiver<()>) {
    // Keep disposable data in memory so concurrent writes and index builds
    // don't compete with other builds for the Docker host's disk.
    let mongo = Mongo::default().with_mount(Mount::tmpfs_mount("/data/db"));
    // MinIO no longer publishes container images. Use the community build.
    let minio = MinIO::default()
        .with_name("pgsty/minio")
        .with_tag("RELEASE.2026-08-04T00-00-00Z")
        .with_mount(Mount::tmpfs_mount("/data"));
    // Match docker-compose.yml and the e2e workflow.
    let meili = Meilisearch::default()
        .with_tag("v1.54.3")
        .with_mount(Mount::tmpfs_mount("/meili_data"));
    let (mongo, minio, meili) = tokio::join!(start(mongo), start(minio), start(meili));
    // Keep ownership until we can explicitly remove every successful start,
    // even if another service or port lookup failed and Drop would honor keep.
    let result = async {
        let mongo_port = host_port(&mongo, 27017).await?;
        let minio_port = host_port(&minio, 9000).await?;
        let meili_port = host_port(&meili, 7700).await?;
        let endpoints = Endpoints {
            mongo: format!("mongodb://127.0.0.1:{mongo_port}"),
            minio: format!("http://127.0.0.1:{minio_port}"),
            meili: format!("http://127.0.0.1:{meili_port}"),
        };
        if ready.send(endpoints).is_ok() {
            let _ = stop.await;
        }
        Ok::<_, String>(())
    }
    .await;
    tokio::join!(remove(mongo), remove(minio), remove(meili));
    result.expect("Failed to start integration services");
}

async fn host_port<I: Image>(
    result: &Result<ContainerAsync<I>, TestcontainersError>,
    port: u16,
) -> Result<u16, String> {
    result
        .as_ref()
        .map_err(|e| format!("{e:?}"))?
        .get_host_port_ipv4(port)
        .await
        .map_err(|e| e.to_string())
}

async fn remove<I: Image>(result: Result<ContainerAsync<I>, TestcontainersError>) {
    if let Ok(container) = result {
        let id = container.id().to_owned();
        if let Err(error) = container.rm().await {
            // The test whose output the owner thread inherited has ended.
            let _ = writeln!(std::io::stderr(), "Failed to remove {id}: {error}");
        }
    }
}
