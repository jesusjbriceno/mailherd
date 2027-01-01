<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/mailherd-dark.svg">
    <img alt="MailHerd" src="assets/brand/mailherd.svg" width="560">
  </picture>
</h1>

**Your mail. Your rules. Your infrastructure.**

MailHerd is an open-source desktop app for understanding and organizing several inboxes from your own computer while you keep your preferred mail client. It has no MailHerd server and works without an AI service.

[Español](README.es.md) · [Documentation](docs/README.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Privacy](PRIVACY.md#mailherd-privacy-policy)

![MailHerd on Windows with the inventory of two of its four fictitious sample accounts](docs/assets/inventario.png)

> **Status: early development.** The app runs on Windows and one real Gmail account has completed its inventory. There are no signed downloads yet, so you need to build it from source.

## Why

Cleaning up years of mail usually means giving a third-party service access to every message, or repeating the same work in each account. MailHerd reads each account from your computer and shows who fills it. Future versions will propose changes that you can inspect first. For example, if a store sends you a receipt and a promotion on the same day, MailHerd should explain why the receipt is protected before suggesting that you clean up the promotion.

## What works today

| Area | Status |
| --- | --- |
| Inventory by account: messages, threads, read and unread, estimated size and main senders | Available |
| Detail of one account or all of them together: every sender, with search, and messages by month | Available. Measured with simulated mailboxes of 200,000 messages; a large real mailbox still needs testing |
| Sample accounts with fictitious data, to try the app without connecting anything | Available |
| Gmail, read-only, with separate access for each account | Available on Windows. Tested with one real account of 855 messages. Several real accounts at once and large mailboxes still need testing |
| IMAP, read-only, with an application password | In testing. The window works on Windows, but reading has only been tested with a simulated server and no real account has been used |
| Pause, close or lose power, then resume | Available |
| Encrypted inventories and protected credentials | Available on Windows |
| Personal Outlook accounts, read-only | In development. The connector and the window have only been tested with a simulated server. Accounts cannot be connected until MailHerd is registered with Microsoft |
| Rules | Simulation only, one account at a time: see which messages a rule would archive or protect, and why. Rules are not saved and never change your mail. MailHerd does not know which messages are starred |
| Running rules, reversible cleanup and agents | Planned. Only laboratories with synthetic data exist |
| macOS and Linux | Planned. The engine is tested there, but real accounts cannot be connected yet |

## Privacy by design

- MailHerd asks Google only for `gmail.metadata`. It cannot read message bodies or change your mail, and it does not request subjects.
- The inventory is stored on your computer, encrypted with SQLCipher. Windows protects the key, the Gmail credentials and the IMAP password for your user account.
- You create your own Google access, so it does not pass through a shared MailHerd service. The [Gmail guide (Spanish)](docs/13-gmail/README.md) explains each step. The [IMAP guide (Spanish)](docs/14-imap/README.md) explains how to add an IMAP account with an application password. An IMAP password opens the whole mailbox even though MailHerd only reads it, so use an application password that you can cancel.
- This does not protect you from malware already running as your user. The [threat model (Spanish)](docs/04-security/amenazas.md) describes the limits. There has been no independent security audit.

## Build and test

The engine, mail connectors, credential vault and account service are Rust crates. You need stable Rust, a C compiler, Perl and make.

```sh
git clone https://github.com/jesusjbriceno/mailherd.git
cd mailherd
cargo test --locked
```

These tests use simulated servers and synthetic data. They never contact a mail provider.

To create the Windows installer, install the Tauri 2 CLI and run this from `apps/desktop` on Windows:

```sh
tauri build --bundles nsis
```

The installer is unsigned, and Smart App Control may block it. The [environment guide (Spanish)](docs/11-environment/README.md) covers requirements and known limits.

The documentation checks and design labs need Node.js 24.24.0 and no packages. Run `npm run verify`.

## How it is organized

| Path | Responsibility |
| --- | --- |
| [apps/desktop](apps/desktop/src/main.rs) | Tauri app and its window |
| [crates/service](crates/service/src/lib.rs) | Accounts, permissions and one worker per account |
| [crates/gmail](crates/gmail/src/lib.rs) | Read-only Gmail connector and authorization |
| [crates/imap](crates/imap/src/lib.rs) | Read-only IMAP connector, tested with a simulated server |
| [crates/outlook](crates/outlook/src/lib.rs) | Read-only Outlook connector, tested with a simulated server |
| [crates/oauth](crates/oauth/src/lib.rs) | Secure browser return shared by Gmail and Outlook |
| [crates/engine](crates/engine/src/lib.rs) | Resumable inventory on SQLite |
| [crates/vault](crates/vault/src/lib.rs) | Credentials protected by the operating system |
| [tools/bench](docs/12-poc/README.md) | Synthetic labs used to design inventory, rules and agents |

The [desktop decision record (Spanish)](docs/adr/0003-aplicacion-de-escritorio.md) explains why the project uses Rust and Tauri.

## Take part

Issues and pull requests are welcome in English or Spanish. Provider details, reproducible cases and trials on other systems are especially useful. Never attach real mail, addresses, tokens or client files. Start with the [contribution guide (Spanish)](CONTRIBUTING.md). Report vulnerabilities through the [private channel](https://github.com/jesusjbriceno/mailherd/security/advisories/new).

Most of the detailed documentation is in Spanish.

## License

Code and artwork are available under [Apache-2.0](LICENSE). For forks, attribution and the use of Argos, see the [brand guidelines (Spanish)](docs/02-brand/marca.md).

A project by Universo Invisible.
