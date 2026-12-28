# Deployment Guide

Run the Docker demo locally, then plan a separate production deployment with private storage and your own credentials.

## Prerequisites

- Docker 24+ and Docker Compose v2
- MongoDB 7+
- S3-compatible storage (AWS S3, MinIO, Garage)
- OIDC identity provider (Keycloak, Auth0, Okta)

## Docker Compose Deployment

Use an isolated machine. The demo exposes service ports and uses known credentials.

```bash
# Clone the repository
git clone https://github.com/dghilardi/lekton.git
cd lekton

# Start all services
docker compose up -d --build lekton demo-loader

# Check service health
docker compose ps
```

### Environment Variables

| Variable            | Required | Description                        |
|---------------------|----------|------------------------------------|
| `LKN__DATABASE__URI`       | No       | MongoDB connection string (defaults to localhost)          |
| `LKN__STORAGE__BUCKET`         | Yes      | S3 bucket for content storage      |
| `LKN__STORAGE__ENDPOINT`       | No       | Custom S3 endpoint (Garage, MinIO) |
| `AWS_ACCESS_KEY_ID` | No       | S3 access key if using static credentials                      |
| `AWS_SECRET_ACCESS_KEY` | No   | S3 secret key if using static credentials                      |
| `LKN__AUTH__SERVICE_TOKEN`     | No       | Legacy shared token. Prefer scoped service tokens.       |
| `LKN__AUTH__DEMO_MODE`         | No       | Enable demo auth (never in prod!)  |
| `LKN__SERVER__LOG_FILTER`          | No       | Log level filter                   |

## Kubernetes Deployment

These excerpts illustrate the topology. Replace the image placeholder with a pinned build, provide the `lekton-secrets` Secret and configure [production sign-in](https://dghilardi.github.io/lekton/docs/authentication/) and TLS before exposing the service.

### Topology

```mermaid
graph LR
    Internet((Internet))
    subgraph k8s["Kubernetes — namespace: lekton"]
        Ingress["Ingress\nnginx"]
        Lekton["lekton\n2 replicas"]
        Mongo[("MongoDB\nStatefulSet")]
        Garage[("S3 Garage\nStatefulSet")]
        Meili[("Meilisearch\nStatefulSet")]
    end

    Internet -->|HTTPS :443| Ingress
    Ingress --> Lekton
    Lekton --> Mongo
    Lekton --> Garage
    Lekton --> Meili
```

### Namespace Setup

```bash
kubectl create namespace lekton
```

### ConfigMap

```yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: lekton-config
  namespace: lekton
data:
  LKN__DATABASE__URI: "mongodb://mongo-svc.lekton:27017"
  LKN__STORAGE__BUCKET: "lekton-docs"
  LKN__STORAGE__ENDPOINT: "http://garage-svc.lekton:3900"
  LKN__SERVER__LOG_FILTER: "lekton=info"
```

### Deployment

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: lekton
  namespace: lekton
spec:
  replicas: 2
  selector:
    matchLabels:
      app: lekton
  template:
    metadata:
      labels:
        app: lekton
    spec:
      containers:
        - name: lekton
          image: registry.example.com/lekton:0.48.0
          ports:
            - containerPort: 3000
          envFrom:
            - configMapRef:
                name: lekton-config
            - secretRef:
                name: lekton-secrets
          readinessProbe:
            httpGet:
              path: /health/ready
              port: 3000
            initialDelaySeconds: 5
            periodSeconds: 10
```

## Health Checks

Lekton exposes the following endpoints for monitoring:

- `GET /health` — Checks process liveness
- `GET /health/ready` — Checks readiness for traffic

## Upgrading

1. Back up MongoDB and the bucket. Check the [upgrade guide](https://dghilardi.github.io/lekton/docs/production/#prepare-for-an-upgrade).
2. Deploy the new server and its matching static assets together.
3. Check `GET /health/ready`, a protected page and a test publication.

> **Note:** Database migrations are handled automatically on startup.

## Resources

The following assets are available for reference:

- [Sample configuration files (zip)](/api/v1/assets/deployment/sample-config.zip) — Includes nginx.conf and .env.example
- [Deployment runbook (PDF)](/api/v1/assets/deployment/runbook.pdf) — Step-by-step deployment checklist

## Troubleshooting

### Common Issues

**Container fails to start:**
- Verify MongoDB is reachable: `mongosh $LKN__DATABASE__URI`
- Verify S3 is reachable: `curl $LKN__STORAGE__ENDPOINT`
- Check logs: `docker compose logs lekton`

**Documents not appearing:**
- Verify the ingest API is working: check `docker compose logs demo-loader`
- Check the service token’s scope and the source’s publishing-token list.
