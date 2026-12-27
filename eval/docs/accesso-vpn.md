+++
access_level = "internal"
source_id = "aurora-it"
tags = ["vpn", "sicurezza"]
+++
# Accesso alla VPN

## Prima configurazione

1. Installa WireGuard dal catalogo software aziendale.
2. Entra su `vpn.aurora.example` con l'account aziendale e scarica il profilo. Il profilo è personale: non copiarlo su un altro computer.
3. Attiva il tunnel. Al primo collegamento conferma la notifica sul telefono.

## Rinnovo

Il profilo dura 180 giorni. Una settimana prima della scadenza arriva un messaggio con il collegamento per rinnovarlo. Dopo la scadenza va rifatta la prima configurazione.

## Problemi frequenti

- Il tunnel è attivo ma i siti interni non si aprono: un altro programma ha cambiato il DNS. Deve essere `10.20.0.53`.
- La notifica sul telefono non arriva: controlla che data e ora del telefono siano automatiche.
- Collegamento lento dall'albergo: imposta la MTU a 1280.

## Telefono perso o rubato

Chiama subito l'assistenza IT. Il profilo viene revocato in pochi minuti e serve un nuovo fattore di autenticazione.
