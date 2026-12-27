+++
source_id = "aurora-devices"
tags = ["armadietti", "installazione"]
+++
# Installazione di un armadietto LK200

## Prima di iniziare

Servono un pavimento piano, una presa a 230 V con interruttore dedicato e la copertura della rete cellulare. Misura il segnale nel punto esatto: sotto -105 dBm monta l'antenna esterna. Dimensioni, pesi e assorbimenti sono nella [scheda tecnica](../attachments/aurora-lk200-datasheet.pdf).

## Montaggio

1. Fissa la base al pavimento con quattro tasselli M10.
2. Appoggia il modulo di controllo al centro e i moduli cassetti ai lati, al massimo tre per lato.
3. Collega i moduli con il cavo bus in dotazione. L'ultimo modulo di ogni lato vuole il terminatore.
4. Lascia 5 cm di spazio dietro, per l'aerazione.

## Associazione al server

Accendi l'armadietto e inquadra il codice QR interno con l'app del tecnico. L'associazione richiede circa due minuti. Se il LED resta giallo, controlla l'APN della SIM: deve essere `iot.aurora`.

## Collaudo

Apri e chiudi ogni cassetto dall'app. Il collaudo è valido solo se tutti i sensori delle porte rispondono e se la foto del punto è stata caricata.
