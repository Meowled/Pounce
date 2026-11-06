# Security policy

## Reporting a vulnerability

Please **don't open a public issue**. Report it privately through
[GitHub's private vulnerability reporting](https://github.com/Meowled/Pounce/security/advisories/new) instead. Include:

- what an attacker could do, and what they'd need first
- steps or a minimal proof of concept
- your Pounce version and Windows version

You'll get a reply within a week. Once a fix ships, you're credited in the release notes unless you'd rather not be.

## Supported versions

Only the latest release gets fixes. The app has no auto-update, so update by running the newest `Pounce.Setup.exe`.

## What Pounce does and doesn't do

These boundaries help when judging a report:

- **No network:** Pounce never opens a network connection.
- **Runs as you:** no admin rights or services. It installs per user in `%LOCALAPPDATA%\Programs\Pounce`.
- **Stays out of captures:** the "Hide Pounce from screenshots" setting uses Windows display affinity to keep its own
  windows out of other apps' captures and screen shares.
- **Local data only:** captures, recordings and settings stay under your user profile. Recordings in progress and
  clipboard clips are deleted after 7 days.
