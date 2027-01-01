# Runs on the server, as root. Lists the programs that somebody installed and the containers of
# Docker, or starts, stops or restarts one of them, or tells more about it, or sets whether it
# starts with the server, or gives a container the newest image of its name:
# apps.py install service PACKAGE | apps.py install-lost | apps.py list | apps.py start|stop|restart|about|log|boot-on|boot-off|update service|container ID
import datetime, http.client, json, os, re, socket, subprocess, sys, time, urllib.parse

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


def listening():
    """The ports that others can reach, by the service or the container that listens there."""
    found = {}
    for l in run("ss", "-ltnpH")[1].splitlines():
        f = l.split()
        host, _, port = f[3].rpartition(":") if len(f) > 3 else ("", "", "")
        if not port.isdigit() or host.startswith(("127.", "[::1]", "[::ffff:127.")):
            continue
        for pid in set(re.findall(r"pid=(\d+)", l)):
            try:
                group = open(f"/proc/{pid}/cgroup").read()
            except OSError:
                continue
            for name in set(re.findall(r"/([^/\n]+\.service)\b", group)) | set(re.findall(r"docker[-/]([0-9a-f]{64})", group)):
                found.setdefault(name, set()).add(int(port))
    return found


def services(ports={}):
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
            "ports": sorted(ports.get(name, ())),
            "why": last("journalctl", "-q", "-n", "5", "-o", "cat", "--no-pager", "_SYSTEMD_UNIT=" + name) if state == "failed" else "",
        }


def lost():
    """Programs whose package is gone: an upgrade took them, or only their settings are left."""
    try:
        taken = set(open("/var/lib/crawlspace/lost").read().split())
    except OSError:
        taken = set()
    found = {}
    for part in run("dpkg-query", "-W", "-f", "@${db:Status-Status} ${Package}\n${Conffiles}\n")[1].split("@")[1:]:
        status, _, rest = part.partition(" ")
        name = rest.split("\n")[0].strip()
        if status == "installed":
            taken.discard(name)
        elif status == "config-files":
            # (its old start script lets it look as if it runs)
            found.update({name: u for u in re.findall(r"^ /etc/(?:init\.d|systemd/system)/(\S+) ", rest, re.M)[:1]})
    for name in taken:
        found.setdefault(name, name)
    for name in standard(set(found)):
        found.pop(name)
    for name in sorted(found):
        there = re.search(r"Candidate: (?!\(none\))", run("apt-cache", "policy", name)[1])
        unit = found[name].removesuffix(".service") + ".service"
        yield {"kind": "service", "id": unit, "about": name, "state": "lost", "boot": False, "ports": [],
               "why": ("An upgrade removed it" if name in taken else "Only its settings are left") + ("" if there else ". No source of packages here has it for this release"), "vanishes": not there}


def install(name):
    options = ["-o", "Acquire::http::Timeout=15", "-o", "Acquire::Retries=4", "-o", "DPkg::Lock::Timeout=900", "-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"]
    os.environ["DEBIAN_FRONTEND"] = "noninteractive"
    run("apt-get", "-q", *options, "update", wait=600)
    code, _, said = run("apt-get", "-q", "-y", *options, "install", "--", name, wait=3000)
    sys.stderr.write(said)
    return 57 if code else 0


def docker_is_on():
    # (asking a Docker that is off would start it, by its socket)
    return any(u["ActiveState"] == "active" for u in show(DOCKER).values())


def containers(ports={}):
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
            "ports": sorted({int(b["HostPort"]) for p, to in (c["NetworkSettings"].get("Ports") or {}).items() if p.endswith("/tcp")
                             for b in to or [] if b.get("HostPort") and not b.get("HostIp", "").startswith("127.")} | ports.get(c["Id"], set())),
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


class Docker(http.client.HTTPConnection):
    def __init__(self, wait):
        super().__init__("docker", timeout=wait)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect("/var/run/docker.sock")


def ask(method, path, body=None, wait=120):
    """What Docker itself answers. None: it did not do that."""
    try:
        d = Docker(wait)
        d.request(method, path, json.dumps(body) if body is not None else None, {"Content-Type": "application/json"})
        a = d.getresponse()
        text = a.read().decode("utf-8", "replace")
        if a.status >= 300:
            sys.stderr.write(f"{method} {path}: {a.status} {text}\n")
            return None
        return json.loads(text) if text.strip() else {}
    except (OSError, ValueError, http.client.HTTPException) as e:
        sys.stderr.write(f"{method} {path}: {e}\n")
        return None


def moment(text):
    """The seconds of a time of Docker, such as 2027-01-01T10:20:30.123456789Z."""
    m = re.match(r"(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d):(\d\d)", text or "")
    return max(0, int(datetime.datetime(*map(int, m.groups()), tzinfo=datetime.timezone.utc).timestamp())) if m else 0


def lines(kind, name):
    """The last ones of its log, each with its time here."""
    out = []
    if kind == "service":
        said = run("journalctl", "-q", "-n", "300", "-o", "short-unix", "--no-pager", "_SYSTEMD_UNIT=" + name)[1]
        rows = re.findall(r"^(\d+)\.\d+ \S+ [^:]*: ?(.*)$", said, re.M)
    else:
        said = run("docker", "logs", "--timestamps", "--tail", "300", name)[1]
        rows = [(moment(l.split(" ")[0]), l.partition(" ")[2]) for l in said.split("\n") if l]
        # (its two outputs come one after the other)
        rows.sort(key=lambda r: r[0])
    for at, text in rows:
        text = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text.split("\r")[-1] or text).replace("\t", "    ")
        out.append(time.strftime("%m-%d %H:%M:%S", time.localtime(int(at))) + "  " + "".join(c for c in text if c.isprintable())[:400])
    return out


def nfs():
    return [l.split()[1].replace("\\040", " ") for l in open("/proc/mounts") if l.split()[2] in ("nfs", "nfs4")]


def about(kind, name, more):
    d = {"log": lines(kind, name)}
    if not more:
        return d
    if kind == "service":
        u = dict(l.split("=", 1) for l in run("systemctl", "show", "-p", "ActiveEnterTimestampMonotonic,ControlGroup,ActiveState", "--", name)[1].splitlines() if "=" in l)
        if u.get("ActiveState") == "active":
            d["since"] = int(time.time() - time.monotonic() + int(u.get("ActiveEnterTimestampMonotonic") or 0) / 1e6)
        # (what it has open of the shares. Reading the links does not wait for a NAS)
        at, uses = nfs(), set()
        for top, _, files in os.walk("/sys/fs/cgroup" + u["ControlGroup"]) if at and u.get("ControlGroup") else []:
            if "cgroup.procs" in files:
                for pid in open(top + "/cgroup.procs").read().split():
                    try:
                        for f in [f"/proc/{pid}/cwd"] + [f"/proc/{pid}/fd/{n}" for n in os.listdir(f"/proc/{pid}/fd")]:
                            to = os.readlink(f)
                            uses.update(m for m in at if to == m or to.startswith(m + "/"))
                    except OSError:
                        pass
        d["uses"] = sorted(uses)
        return d
    c = ask("GET", f"/containers/{urllib.parse.quote(name)}/json")
    if not c:
        return d
    if c["State"].get("Running"):
        d["since"] = moment(c["State"].get("StartedAt"))
    d["uses"] = sorted({m["Source"] for m in c.get("Mounts") or [] if m.get("Type") == "bind" and m["Source"].startswith(("/mnt/", "/media/", "/srv/", "/opt/", "/home/"))})
    image = ask("GET", f"/images/{c['Image']}/json")
    if image:
        d["made"] = moment(image.get("Created"))
        d["newer"] = newer(c["Config"].get("Image") or "", image)
    return d


def newer(name, image):
    """Whether its registry has another image under this name by now. None: nobody knows."""
    have = {r.rpartition("@")[2] for r in image.get("RepoDigests") or []}
    if name.startswith("sha256:") or not have:
        return None
    if "@" in name:
        return False
    there = ask("GET", f"/distribution/{urllib.parse.quote(name)}/json", wait=20)
    digest = ((there or {}).get("Descriptor") or {}).get("digest")
    return digest not in have if digest else None


def boot(on, kind, name):
    if kind == "service":
        code, _, said = run("systemctl", "enable" if on else "disable", "--", name, wait=120)
    else:
        known = next((a for a in containers() if a["id"] == name), None)
        if not known:
            return 51
        # (one with unless-stopped that is off now would stay off)
        code, _, said = run("docker", "update", "--restart", "no" if not on else "unless-stopped" if known["state"] != "off" else "always", name)
    sys.stderr.write(said)
    return 52 if code else 0


def well(name):
    """Whether it still runs after some seconds, or did its work."""
    for _ in range(6):
        time.sleep(2)
        s = (ask("GET", f"/containers/{urllib.parse.quote(name)}/json") or {}).get("State") or {}
        if s.get("Status") == "exited" and s.get("ExitCode") == 0:
            return True
        if s.get("Status") != "running":
            return False
    return True


def update(name):
    """0, or why not: 53 the image did not come, 54 the new one does not run, so the old one is back,
    55 others use its network, 56 the new one does not run and the old one neither."""
    quoted = urllib.parse.quote(name)
    c = ask("GET", f"/containers/{quoted}/json")
    if not c:
        return 51
    image, old, on, labels = c["Config"]["Image"], c["Image"], c["State"].get("Running"), c["Config"].get("Labels") or {}
    others = [o for o in (ask("GET", f"/containers/{i['Id']}/json") or {} for i in ask("GET", "/containers/json?all=1") or []) if (o.get("HostConfig") or {}).get("NetworkMode") == "container:" + c["Id"]]
    project = labels.get("com.docker.compose.project")
    files = [f for f in labels.get("com.docker.compose.project.config_files", "").split(",") if f]
    service = labels.get("com.docker.compose.service")
    compose = None
    if project and service and files and all(os.path.isfile(f) for f in files):
        tool = ["docker", "compose"] if run("docker", "compose", "version")[0] == 0 else ["docker-compose"]
        compose = tool + ["-p", project, "--project-directory", labels.get("com.docker.compose.project.working_dir") or os.path.dirname(files[0])] + [x for f in files for x in ("-f", f)]
        if run(*tool, "version")[0]:
            compose = None
    with_it = [(o["Config"].get("Labels") or {}) for o in others]
    if any(not compose or l.get("com.docker.compose.project") != project for l in with_it):
        return 55
    # (with a name of its own, as Docker may drop one without)
    keep = "crawlspace-before/" + re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")
    was = (ask("GET", f"/images/{old}/json") or {}).get("Config")
    if was is None or run("docker", "tag", old, keep)[0]:
        return 52
    print("step=Downloading the new version", flush=True)
    code, _, said = run("docker", "pull", image, wait=3000)
    if code:
        sys.stderr.write(said)
        run("docker", "rmi", keep)
        return 53
    new = (ask("GET", f"/images/{urllib.parse.quote(image)}/json") or {}).get("Id")
    if new == old:
        run("docker", "rmi", keep)
        return 0
    print("step=Starting the new version", flush=True)
    if compose:
        def up():
            """Makes it again from the image that has its name now, and with it those on its network."""
            code, _, said = run(*compose, "up", "-d" if on else "--no-start", "--no-deps", "--pull", "never", service, wait=900)
            for l in with_it:
                run(*compose, "up", "-d", "--no-deps", "--force-recreate", "--pull", "never", l["com.docker.compose.service"], wait=900)
            sys.stderr.write(said)
            return code == 0
        good = up() and (not on or well(name))
        if not good:
            print("step=Putting the old version back", flush=True)
            run("docker", "tag", keep, image)
            back = up() and (not on or well(name))
            run("docker", "rmi", keep)
            return 54 if back else 56
    else:
        before = f"{name}-before-crawlspace"
        config = dict(c["Config"])
        # (what came from the old image comes from the new one from now on)
        for k in ("Cmd", "Entrypoint", "WorkingDir", "User", "Healthcheck", "StopSignal", "Shell", "OnBuild"):
            if config.get(k) == was.get(k):
                config.pop(k, None)
        config["Env"] = [e for e in config.get("Env") or [] if e not in (was.get("Env") or [])]
        config["Labels"] = {k: v for k, v in labels.items() if (was.get("Labels") or {}).get(k) != v}
        for k in ("Volumes", "ExposedPorts"):
            config[k] = {p: v for p, v in (config.get(k) or {}).items() if p not in (was.get(k) or {})}
        if config.get("Hostname") == c["Id"][:12]:
            config.pop("Hostname")
        host = dict(c["HostConfig"])
        # (a volume without a name would be another one in the new container)
        binds = {b.split(":")[1] for b in host.get("Binds") or [] if ":" in b} | {m["Target"] for m in host.get("Mounts") or []}
        host["Binds"] = (host.get("Binds") or []) + [f"{m['Name']}:{m['Destination']}" + ("" if m.get("RW", True) else ":ro") for m in c.get("Mounts") or [] if m.get("Type") == "volume" and m["Destination"] not in binds]
        nets = {}
        if not host["NetworkMode"].startswith(("container:", "host", "none")):
            for n, e in (c["NetworkSettings"].get("Networks") or {}).items():
                nets[n] = {"IPAMConfig": e.get("IPAMConfig"), "Links": e.get("Links"), "DriverOpts": e.get("DriverOpts"),
                           "Aliases": [a for a in e.get("Aliases") or [] if a != c["Id"][:12]] if n not in ("bridge", "default") else None}
        run("docker", "stop", name, wait=300)
        if ask("POST", f"/containers/{quoted}/rename?name={urllib.parse.quote(before)}") is None:
            run("docker", "start", name) if on else None
            return 52
        made = ask("POST", f"/containers/create?name={quoted}", {**config, "Image": image, "HostConfig": host, "NetworkingConfig": {"EndpointsConfig": nets}})
        good = made is not None and (not on or ask("POST", f"/containers/{quoted}/start") is not None and well(name))
        if not good:
            print("step=Putting the old version back", flush=True)
            if made is not None:
                run("docker", "rm", "-f", name)
            back = ask("POST", f"/containers/{urllib.parse.quote(before)}/rename?name={quoted}") is not None
            run("docker", "tag", keep, image)
            run("docker", "rmi", keep)
            return 54 if back and (not on or ask("POST", f"/containers/{quoted}/start") is not None) else 56
        run("docker", "rm", before)
    # (Docker keeps it if something else uses it)
    run("docker", "rmi", keep)
    run("docker", "rmi", old)
    return 0


if sys.argv[1] == "list":
    ports, away = listening(), list(lost())
    gone = {a["id"] for a in away}
    for a in away + [s for s in services(ports) if s["id"] not in gone] + list(containers(ports)):
        print("app=" + json.dumps(a))
    print("apps=1")
elif sys.argv[1] in ("about", "log"):
    print("about=" + json.dumps(about(sys.argv[2], sys.argv[3], sys.argv[1] == "about")))
elif sys.argv[1] == "install":
    sys.exit(install(next((a["about"] for a in lost() if a["id"] == sys.argv[3]), "") or sys.exit(51)))
elif sys.argv[1] == "install-lost":
    for a in lost():
        if a["why"] == "An upgrade removed it":
            install(a["about"])
elif sys.argv[1] in ("boot-on", "boot-off"):
    sys.exit(boot(sys.argv[1] == "boot-on", *sys.argv[2:4]))
elif sys.argv[1] == "update":
    sys.exit(update(sys.argv[3]))
else:
    sys.exit(act(*sys.argv[1:4]))
