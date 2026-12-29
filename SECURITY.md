# Security

## Reporting a problem

Please don't open a public issue for a security problem. Use [**Report a vulnerability**](https://github.com/jughead-z/kuppo-notch/security/advisories/new) instead, which only the maintainer can see. Say which version you use, what happens, and how to repeat it.

## Supported versions

Only the [latest release](https://github.com/jughead-z/kuppo-notch/releases/latest) gets fixes. Kuppo tells you about new versions, and updates with one click.

## Checking a download

Every release is built by GitHub Actions from the code here. With the [GitHub CLI](https://cli.github.com) you can check that your copy is one of them:

```powershell
gh attestation verify Notch.exe --repo jughead-z/kuppo-notch
```
