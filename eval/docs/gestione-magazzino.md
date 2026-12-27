+++
source_id = "aurora-magazzino"
tags = ["magazzino", "wms"]
+++
# Gestione del magazzino

## Ubicazioni

Ogni posto ha un codice come `B-07-3`: corsia, colonna e livello. I livelli 1 e 2 sono per i prodotti che escono ogni giorno, così gli addetti non usano la scala.

## Ricevimento merce

Alla ricezione si confrontano i colli con l'avviso di spedizione (ASN) mandato dal negozio. Le differenze si registrano subito con la causale `DIFF-ASN`. Senza avviso la merce resta nell'area gialla finché il negozio non risponde.

## Inventario ciclico

Ogni notte il sistema propone 40 ubicazioni da contare. Si contano per primi i prodotti di classe A, almeno una volta al mese. Se la differenza supera il 2% si ripete il conteggio con un secondo addetto.

## Sincronizzazione con il negozio

Le giacenze vanno al negozio online ogni 5 minuti. L'intervallo si cambia con la variabile `WMS_SYNC_INTERVAL`, in secondi. Sotto i 60 secondi il connettore Magento comincia a perdere aggiornamenti.

## Picking a onde

Gli ordini si preparano a gruppi, chiamati onde, ognuno legato all'ora di partenza di un camion. Un'onda si chiude 45 minuti prima della partenza. Gli ordini arrivati dopo vanno nell'onda seguente.
