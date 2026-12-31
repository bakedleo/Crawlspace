# Runs on the server, as root. Lists the programs that somebody installed and the containers of
# Docker, or starts, stops or restarts one of them:
# apps.py list | apps.py start|stop|restart service|container ID
import json, os, re, subprocess, sys, time

# The packages with services that Ubuntu Server 22.04 to 26.04 comes with, by their tasks and
# priorities in the archive, and those that belong to Crawlspace's own setup or only help others.
STANDARD = set("""apparmor apport apport-core-dump-handler apt base-files bolt chrony cloud-init cloud-init-base
console-setup-linux cron cryptsetup dbus dmeventd dpkg dracut-core e2fsprogs finalrd friendly-recovery fwupd
irqbalance kdump-tools kmod libpam-modules-bin logrotate lvm2 lxd-agent-loader lxd-installer man-db mdadm
modemmanager multipath-tools netplan-generator networkd-dispatcher nftables open-iscsi open-vm-tools
openssh-server packagekit plymouth polkitd pollinate procps rsync rsyslog screen secureboot-db snapd sudo sysstat
systemd systemd-resolved systemd-timesyncd tpm-udev ubuntu-advantage-tools ubuntu-drivers-common ubuntu-pro-client
udev udisks2 ufw unattended-upgrades update-notifier-common usb-modeswitch util-linux uuid-runtime xfsprogs
accountsservice alsa-utils avahi-daemon cryptsetup-initramfs dbus-user-session grub-common grub2-common
initramfs-tools iptables-persistent keyboard-configuration landscape-client landscape-common needrestart
netfilter-persistent nfs-common openssh-sftp-server policykit-1 qemu-guest-agent rpcbind thermald upower
wpasupplicant x11-common containerd containerd.io""".split())
TASKS = {"minimal", "standard", "server", "server-minimal", "server-live", "cloud-image", "cloud-minimal", "openssh-server"}
# (its containers are what counts, so it is in the list only while it is off)
DOCKER = ("docker.service", "snap.docker.dockerd.service")
UNITS = ("/usr/lib/systemd/system/", "/lib/systemd/system/")


def run(*args, wait=30):
    try:
        r = subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT if args[:2] == ("docker", "logs") else subprocess.PIPE, timeout=wait)
        return r.returncode, r.stdout.decode("utf-8", "replace"), (r.stderr or b"").decode("utf-8", "replace")
    except FileNotFoundError:
        return 127, "", ""
    except subprocess.TimeoutExpired:
        return 124, "", "no answer"


def show(names):
    """What systemd knows of these units, each once."""
    seen = {}
    if names:
        want = "Id,Description,LoadState,ActiveState,SubState,UnitFileState,FragmentPath,SourcePath,Type,RemainAfterExit,TriggeredBy"
        for part in run("systemctl", "show", "-p", want, "--", *names)[1].split("\n\n"):
            u = dict(l.split("=", 1) for l in part.splitlines() if "=" in l)
            if u.get("LoadState") == "loaded":
                seen.setdefault(u["Id"], u)
    return seen


def template(name):
    return re.sub(r"@.*(?=\.service$)", "@", name)


def owners(units):
    """The packages of each unit. One that was copied to /etc to change it still has them."""
    paths = {}
    for name, u in units.items():
        paths[name] = {u["SourcePath"] or os.path.realpath(u["FragmentPath"]), u["SourcePath"] or u["FragmentPath"]} | {d + n for d in UNITS for n in (name, template(name))}
    found = {}
    if paths:
        for l in run("dpkg", "-S", *sorted(set().union(*paths.values())))[1].splitlines():
            packages, _, path = l.rpartition(": ")
            if not l.startswith("diversion "):
                found.setdefault(path, set()).update(p.split(":")[0] for p in packages.split(", "))
    return {name: set().union(*(found.get(p, set()) for p in all_)) for name, all_ in paths.items()}


def standard(packages):
    """Those that come with the server also in a release that is newer than this list."""
    out = packages & STANDARD
    rest = sorted(packages - out)
    if rest:
        for part in run("apt-cache", "show", "--no-all-versions", *rest)[1].split("\n\n"):
            f = dict(re.findall(r"^(Package|Task): (.*)", part, re.M))
            if TASKS & set(re.split(r",\s*", f.get("Task", ""))):
                out.add(f.get("Package"))
    return out


def candidate(name, u):
    path = u["FragmentPath"]
    if name.startswith(("crawlspace-", "snap.lxd.", "snap.snapd.")) or not path:
        return False
    if path.startswith("/run/") and not u["SourcePath"].startswith("/etc/init.d/"):
        return False
    # (one that does its work and ends, such as a backup by a timer, is neither on nor off)
    if u["Type"] == "oneshot" and u["RemainAfterExit"] != "yes":
        return False
    return u["UnitFileState"] != "static" or u["ActiveState"] != "inactive"


def last(*args):
    lines = [l for l in run(*args, wait=10)[1].splitlines() if l.strip()]
    text = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", lines[-1]) if lines else ""
    return "".join(c for c in text if c.isprintable()).strip()[:200]


def services():
    names = set()
    for what in (("list-unit-files",), ("list-units", "--all")):
        for l in run("systemctl", *what, "--type=service", "--no-legend", "--plain", "--no-pager")[1].splitlines():
            # (a dot stands before those with a problem)
            f = l.lstrip("●*○× ").split()
            if f and f[0].endswith(".service") and not f[0].endswith("@.service") and f[1:2] not in (["alias"], ["masked"]):
                names.add(f[0])
    units = {n: u for n, u in show(sorted(names)).items() if candidate(n, u)}
    own = owners(units)
    known = standard(set().union(*own.values())) if own else set()
    for name, u in units.items():
        on = u["ActiveState"]
        # (of the packages, those without a program only prepare something or group others)
        if own[name] & known or own[name] and u["Type"] == "oneshot" or name in DOCKER and on == "active":
            continue
        state = "failed" if on == "failed" or u["SubState"] == "auto-restart" else {"active": "on", "reloading": "on", "activating": "busy", "deactivating": "busy"}.get(on, "off")
        yield {
            "kind": "service", "id": name, "about": u["Description"], "state": state,
            "boot": u["UnitFileState"].startswith("enabled") or u["UnitFileState"] == "generated",
            "why": last("journalctl", "-q", "-n", "5", "-o", "cat", "--no-pager", "_SYSTEMD_UNIT=" + name) if state == "failed" else "",
        }


def docker_is_on():
    # (asking a Docker that is off would start it, by its socket)
    return any(u["ActiveState"] == "active" for u in show(DOCKER).values())


def containers():
    if not docker_is_on():
        return
    ids = run("docker", "ps", "-aq", "--no-trunc")[1].split()
    if not ids:
        return
    # (one that is gone since then only leaves itself out)
    try:
        all_ = json.loads(run("docker", "inspect", "--type", "container", *ids)[1] or "[]")
    except ValueError:
        all_ = []
    for c in all_:
        s, h = c["State"], c["HostConfig"]
        now, policy = s["Status"], (h.get("RestartPolicy") or {}).get("Name", "")
        image = c["Config"].get("Image") or ""
        state = {"running": "on", "paused": "paused", "restarting": "failed", "dead": "failed", "removing": "busy"}.get(now, "off")
        yield {
            "kind": "container", "id": c["Name"].lstrip("/"), "about": "" if image.startswith("sha256:") else image.split("@")[0], "state": state,
            "group": (c["Config"].get("Labels") or {}).get("com.docker.compose.project", ""),
            # (one with unless-stopped stays off once it was stopped)
            "boot": policy == "always" or policy == "unless-stopped" and now != "exited",
            "vanishes": bool(h.get("AutoRemove")), "sick": (s.get("Health") or {}).get("Status") == "unhealthy",
            "why": last("docker", "logs", "--tail", "5", c["Id"]) if state == "failed" else "",
        }


def act(what, kind, name):
    """0, or why not: 50 it ended again, 51 it is not there any more, 52 it did not work."""
    known = next((a for a in (services() if kind == "service" else containers()) if a["id"] == name), None)
    if not known:
        return 51
    if kind == "service":
        sockets = [s for s in show([name])[name]["TriggeredBy"].split() if s.endswith(".socket")]
        # (a socket would start it again, and can't start after its service)
        if what == "start" and sockets:
            run("systemctl", "start", "--", *sockets)
        code, _, said = run("systemctl", what, "--", *(sockets if what == "stop" else []), name, wait=600)
        if what == "stop" and code == 0:
            # (many end with an error when they are told to stop, which is none)
            run("systemctl", "reset-failed", "--", name)
    else:
        if what == "stop" and known["vanishes"]:
            return 52
        code, _, said = run("docker", "unpause" if what == "start" and known["state"] == "paused" else what, name, wait=600)
    if code:
        sys.stderr.write(said)
        return 50 if kind == "service" and what != "stop" and show([name]).get(name, {}).get("ActiveState") in ("failed", "activating") else 52
    if what != "stop":
        time.sleep(4)
        if kind == "service":
            return 0 if show([name]).get(name, {}).get("ActiveState") == "active" else 50
        said = run("docker", "inspect", "--type", "container", "-f", "{{.State.Status}} {{.State.ExitCode}}", name)[1].split()
        # (some do one thing and end, which is fine)
        return 0 if said[:1] == ["running"] or said == ["exited", "0"] else 50
    return 0


if sys.argv[1] == "list":
    for a in list(services()) + list(containers()):
        print("app=" + json.dumps(a))
    print("apps=1")
else:
    sys.exit(act(*sys.argv[1:4]))
