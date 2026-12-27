+++
access_level = "internal"
source_id = "aurora-operations"
tags = ["backup", "disaster-recovery"]
+++
# Backup e ripristino

## Obiettivi

Per il database delle spedizioni si possono perdere al massimo 5 minuti di dati (RPO) e il servizio deve tornare entro 2 ore (RTO). Per i sistemi interni i valori sono 24 ore e 1 giorno lavorativo.

## Cosa viene salvato

PostgreSQL ha un backup completo ogni notte alle 01:30 e l'archivio continuo dei WAL. Le copie restano 35 giorni nello storage di Francoforte e una copia settimanale va in un secondo account, senza permesso di cancellazione.

## Ripristinare a un momento preciso

1. Ferma il servizio `shipments-writer`, così nessuno scrive durante l'operazione.
2. Crea un cluster nuovo con `pgbackrest restore --type=time --target="<data e ora>"`.
3. Confronta il numero di spedizioni con l'ultimo rapporto orario.
4. Cambia il DNS `db-primary` verso il cluster nuovo e riavvia i servizi.

Non ripristinare mai sopra il cluster esistente: serve per capire che cosa è successo.

## Prova semestrale

A marzo e a settembre si ripristina il database in un ambiente isolato e si misura il tempo. L'ultima prova ha richiesto 74 minuti.
