//! One set of Docker services per integration test process. Only their addresses
//! cross runtime boundaries. Each test creates its own clients and data.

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
    // Docker can finish creating a container minutes after the client timed
    // out. In that case testcontainers never got an ID to register or drop.
    if matches!(
        result,
        Err(TestcontainersError::Client(ClientError::CreateContainer(
            DockerError::RequestTimeoutError
        )))
    ) {
        eprintln!("Docker create timed out. Waiting for {name} to remove it.");
        if let Ok(docker) = docker_client_instance().await {
            let remove = async {
                loop {
                    let options = RemoveContainerOptionsBuilder::new().v(true).build();
                    match docker.remove_container(&name, Some(options)).await {
                        Err(DockerError::DockerResponseServerError {
                            status_code: 404, ..
                        }) => {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                        result => return result,
                    }
                }
            };
            if !matches!(
                tokio::time::timeout(Duration::from_secs(180), remove).await,
                Ok(Ok(()))
            ) {
                eprintln!("Could not confirm removal of {name}");
            }
        }
    }
    result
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
    let mongo = mongo.expect("Failed to start MongoDB");
    let minio = minio.expect("Failed to start MinIO");
    let meili = meili.expect("Failed to start Meilisearch");

    let mongo_port = mongo.get_host_port_ipv4(27017).await.unwrap();
    let minio_port = minio.get_host_port_ipv4(9000).await.unwrap();
    let meili_port = meili.get_host_port_ipv4(7700).await.unwrap();
    ready
        .send(Endpoints {
            mongo: format!("mongodb://127.0.0.1:{mongo_port}"),
            minio: format!("http://127.0.0.1:{minio_port}"),
            meili: format!("http://127.0.0.1:{meili_port}"),
        })
        .unwrap();

    let _ = stop.await;
    let (mongo, minio, meili) = tokio::join!(mongo.rm(), minio.rm(), meili.rm());
    for result in [mongo, minio, meili] {
        if let Err(error) = result {
            eprintln!("Failed to remove test container: {error}");
        }
    }
}
