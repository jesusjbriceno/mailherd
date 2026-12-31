<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/mailherd-dark.svg">
    <img alt="MailHerd" src="assets/brand/mailherd.svg" width="560">
  </picture>
</h1>

**Your mail. Your rules. Your infrastructure.**

MailHerd is a free software project for organizing several inboxes from your own computer while keeping your preferred mail client. Gmail, Outlook and IMAP are target providers. The design works without an AI service.

**Status · Design stage.** The repository includes documentation, visual assets and a [synthetic storage benchmark](docs/05-technology/mediciones.md) (Spanish). The [desktop prototype (Spanish)](docs/11-environment/README.md) inventories four fictitious accounts. The read-only Gmail connection is built, and a first real account has connected, read its messages and withdrawn access. The first milestone is an installable desktop app that takes a read-only inventory of your Gmail accounts. It will start on Windows with [Rust and Tauri (Spanish)](docs/adr/0003-aplicacion-de-escritorio.md). There are no releases to download yet.

**Try the [offline interface prototype](docs/09-interface/README.md).** Open [index.html](docs/09-interface/index.html) from a local clone to explore two simulated accounts, inspect proposals and edit rules. Reloading resets the demo.

With Git and Node.js 24.24.0, run `npm run verify` or `node tools/verify.mjs` from the repository root. No package installation is required. See the [environment guide (Spanish)](docs/11-environment/README.md).

Run `npm run poc` to check the [read-only inventory specification (Spanish)](docs/12-poc/README.md) against an in-memory provider.

The [draft guide to connecting Gmail (Spanish)](docs/13-gmail/README.md) explains how each person will enable their own accounts.

The [provider assessment (Spanish)](docs/03-providers/viabilidad.md) compares documented capabilities and lists tests still to run with simulated accounts.

The [threat model](docs/04-security/amenazas.md) and [security test plan](docs/04-security/pruebas.md) describe proposed safeguards in Spanish. Implementation and verification are pending.

The proposed [inventory architecture (Spanish)](docs/06-architecture/arquitectura.md) describes how work resumes after interruption and how account access is checked.

The [capability model (Spanish)](docs/07-capabilities/modelo.md) distinguishes missing permissions, unsupported operations, temporary outages and unknown capabilities. A local experiment uses simulated accounts.

Run the [local rule simulator (Spanish)](docs/08-rules/pruebas.md) to inspect proposals on synthetic messages. It cannot change a mailbox.

The [agent laboratory (Spanish)](docs/10-agents/contrato.md) tests account permissions, aggregate reports and inactive rule drafts without external agents or models.

Imagine receiving a receipt and a promotion from the same store. MailHerd should explain why the receipt is protected and show the promotion as a cleanup candidate before anything changes.

[Español](README.es.md) · [Documentation](docs/README.md) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

Documentation is primarily in Spanish. The code and artwork are licensed under [Apache-2.0](LICENSE). For forks, attribution and the use of Argos, see the [brand guidelines (Spanish)](docs/02-brand/marca.md).

A project by Universo Invisible. [MailHerd visual identity (Spanish)](docs/02-brand/identidad.md)
