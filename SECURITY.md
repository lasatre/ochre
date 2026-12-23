# Security

Please report a vulnerability privately with GitHub's private vulnerability reporting: open the
repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue
for it.

Ochre is early, maintained in spare time, and has had no independent security review. There are no
releases yet, so fixes go to `main`.

Worth knowing: Ochre runs coding agents that can execute commands on your machine, within the
permission mode you choose. Access from other devices is off until you turn it on
([DECISIONS.md](DECISIONS.md), ADR-032).
