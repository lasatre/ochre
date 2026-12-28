# Security

Please report a vulnerability privately with GitHub's private vulnerability reporting: open the
repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue
for it.

Ochre is early and has had no independent security review. There are no releases yet, so fixes go
to `main`.

Worth knowing: Ochre runs coding agents that can execute commands on your machine, within the
permission mode you choose. Access from other devices is off until you turn it on
([DECISIONS.md](DECISIONS.md), ADR-032).

## Other machines

Ochre's window can be paired with Ochre on another computer. The two do not trust each other alike:
the token this computer gets lets it control the other one as far as the pairing allows, while the
other one gets nothing of this one.

What a paired machine **cannot** do to this computer, also when it has been taken over:

- open a file, a folder, a program or an editor here, or start anything;
- read, write or look at a file here, except its own folder with the window's drafts for it, and
  single files you pick or drop yourself;
- open a link by itself. A link opens after your click, only as a web address, and not when it names
  this computer (`localhost`, `127.0.0.1` and their other spellings);
- use the microphone, the keyboard hook, SnapShots, web views, the `PATH` or the environment, or
  learn whether you are at the computer;
- change your keys, themes, language or the icon, or learn this computer's own settings: its look, its
  keys, its microphones and everything else that belongs to a device is left out of what is sent.

Dictation, the microphone test and SnapShots do work while a paired machine is in front, because you start
them and this computer's settings decide. Your speech is written down by this computer or the service you
chose here; the machine gets the text you then send. A SnapShot goes into the draft you are writing, so it is
uploaded to the machine that is in front: the switcher and the line under the message box name it.

What it **can** do: show you any text and any web link, so read an address before you click it; see
what you send it and the files you attach; show notifications and play Ochre's own sounds. Two kinds of
address cannot be recognised as this computer: a name whose DNS entry points to `127.0.0.1`, and this
computer's own address in your network. It can also fill this computer's memory until Ochre stops, and
the agents here with it: single messages and pictures are bounded, their sum is not. Pair only with computers
you trust.

The token lies in Ochre's data folder. On Windows it is encrypted for your Windows account (DPAPI), so a
copy of the disk or a backup is of no use without it. On Linux only its file permissions protect it
(0600), so a copy of the disk or a backup holds it readable. On neither does it protect against a program that runs
as you. The token is bound to the address it was made for: an edited machine list does not send it elsewhere.
Without a valid certificate it is sent only where you accepted plain HTTP, or to this computer itself.
So that its threads can be read while a machine is off, this computer keeps a copy of its lists and of the threads
opened last. The copy is protected as the token is, and it is deleted when the machine ends the pairing.
Removing a machine signs this computer out there and deletes the token and everything kept for the machine. When the
machine cannot be reached, end the session in its own Settings.

### Over SSH

Ochre starts the `ssh` program of this computer, so your keys, agent, config and known hosts apply. Ochre reads the host
names in `~/.ssh/config` and the files it includes, and no key.

- A new host key is always shown to you first, also when your config would accept it. A changed key is
  refused. `StrictHostKeyChecking yes` in your config stays in force, and a key that only DNS vouches for is asked about.
- Passwords, passphrases and codes are asked in Ochre's window and handed to `ssh` over a loopback connection
  that needs a one-time secret. They are not stored, logged or put into an argument or the environment. While
  nobody asked for a connection, `ssh` may not ask either, and a refused sign-in is not repeated.
- A jump host (`ProxyJump`) is reached by a second `ssh` that `ssh` starts itself. It asks in the same window, but
  follows your config alone: what this list says about host keys and forwardings does not hold for it.
- Agent and X11 forwarding, the port forwardings and the local commands of your config are off for this connection.
- What you type as a host is one argument after `--`. Names that start with `-` or hold spaces, control characters or
  what a shell reads are refused. The command that runs there is fixed.
- The tunnel leads to the port there that serves paired computers only. MCP and the token of that Ochre's own user are not
  behind it.
- What the other computer prints is limited in length and shown as plain text. It cannot open a connection to this one.

The tunnel ends at a port on this computer that only this computer can reach. Other programs and users here
can reach it too, as with `ssh -L`, and need a token to do anything there. Who can sign in over SSH as you can pair:
that account can read Ochre's data anyway.

Before it is paired, an Ochre you opened to your network tells anyone who asks its name, its
operating system, a random number that stays the same (so a paired computer knows it again) and whether
it takes plain HTTP. The name is the computer's own until you change it in Settings.
