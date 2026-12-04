from pathlib import Path
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
FILE = ROOT / "runtime/daia-searxng-verify-container"

CID = "a" * 64
INTERNAL_ID = "b" * 64
EGRESS_ID = "c" * 64

scope = {"__name__": "searxng_verifier"}
exec(compile(FILE.read_text(), str(FILE), "exec"), scope)

verify = scope["verify"]
valid_id = scope["valid_id"]



VOLUME_DESTINATIONS = ("/etc/searxng", "/var/cache/searxng")
VOLUME_NAMES = ("1" * 64, "2" * 64)


def volume_mounts():
    return [
        {
            "Type": "volume",
            "Name": name,
            "Driver": "local",
            "Destination": destination,
            "Source": "/var/lib/docker/volumes/" + name + "/_data",
            "RW": True,
            "Mode": "",
            "Propagation": "",
        }
        for name, destination in zip(
            VOLUME_NAMES, VOLUME_DESTINATIONS
        )
    ]


def volume_metadata(name):
    assert name in VOLUME_NAMES

    return {
        "Name": name,
        "Driver": "local",
        "Scope": "local",
        "Mountpoint": "/var/lib/docker/volumes/" + name + "/_data",
        "Options": None,
        "Labels": {"com.docker.volume.anonymous": ""},
    }


def created_attachment():
    return {
        "NetworkID": "",
        "EndpointID": "",
        "IPAddress": "",
        "GlobalIPv6Address": "",
        "Gateway": "",
        "IPv6Gateway": "",
        "MacAddress": "",
        "IPPrefixLen": 0,
        "GlobalIPv6PrefixLen": 0,
        "IPAMConfig": None,
        "Links": None,
        "DriverOpts": {},
    }


def fixture():
    container = {
        "Id": CID,
        "Name": "/daia-searxng",
        "Image": "sha256:be131d45cb5daf22a1f47c530b6d11063c76e53bf0efa99d047b07e4b3d4274d",
        "Config": {
            "Env": ["SEARXNG_SETTINGS_PATH=/run/daia-searxng-settings.yml"],
            "Volumes": {path: {} for path in VOLUME_DESTINATIONS},
            "Labels": {
                "org.daia.component": "searxng",
                "org.daia.managed": "true",
            }
        },
        "HostConfig": {
            "Privileged": False,
            "SecurityOpt": ["no-new-privileges:true"],
            "NetworkMode": "daia-rag-internal",
            "PortBindings": {},
            "Binds": None,
            "Mounts": [{"Type": "bind", "Source": "/var/lib/daia/searxng-settings/settings.yml", "Target": "/run/daia-searxng-settings.yml", "ReadOnly": True}],
        },
        "Mounts": [{"Type": "bind", "Source": "/var/lib/daia/searxng-settings/settings.yml", "Destination": "/run/daia-searxng-settings.yml", "RW": False, "Propagation": "rprivate"}] + volume_mounts(),
        "State": {
            "Running": True,
            "Paused": False,
            "Restarting": False,
            "Status": "running",
        },
        "NetworkSettings": {
            "Networks": {
                "daia-rag-internal": {
                    "NetworkID": INTERNAL_ID
                },
                "daia-searxng-egress": {
                    "NetworkID": EGRESS_ID
                },
            }
        },
    }

    def make_network(name, network_id, internal, component):
        return {
            "Name": name,
            "Id": network_id,
            "Driver": "bridge",
            "Internal": internal,
            "Labels": {
                "org.daia.component": component,
                "org.daia.managed": "true",
            },
            "Containers": {CID: {}},
        }

    return (
        container,
        make_network(
            "daia-rag-internal",
            INTERNAL_ID,
            True,
            "rag",
        ),
        make_network(
            "daia-searxng-egress",
            EGRESS_ID,
            False,
            "searxng",
        ),
    )


class SearxngSecurityTests(unittest.TestCase):
    def check(self, mutation=None, allowed=True,
              volume_change=None, owner=None):
        container, internal, egress = fixture()

        if mutation:
            mutation(container, internal, egress)

        def mock_inspect(*args):
            if args[:2] == ("volume", "inspect"):
                value = volume_metadata(args[2])
                value.update(volume_change or {})
                return [value]
            if args[:2] == ("container", "ls"):
                return CID if owner is None else owner
            if args[:2] == ("container", "inspect"):
                return [container]
            if args == (
                "network", "inspect", "daia-rag-internal"
            ):
                return [internal]
            if args == (
                "network", "inspect", "daia-searxng-egress"
            ):
                return [egress]
            raise AssertionError(args)

        with patch.dict(
            verify.__globals__,
            {
                "inspect": mock_inspect,
                "verify_settings_file": lambda: None,
            },
        ):
            with patch("os.geteuid", return_value=0):
                if allowed:
                    self.assertEqual(verify(CID), CID)
                else:
                    with self.assertRaises(PermissionError):
                        verify(CID)

    def test_valid_id(self):
        self.assertTrue(valid_id(CID))
        self.assertFalse(valid_id("not-an-id"))
        self.assertFalse(valid_id("g" * 64))

    def test_authorized_identity(self):
        self.check()

    def test_stopped_created_without_active_membership(self):
        def mutate(c, internal, egress):
            c["State"]["Running"] = False
            c["State"]["Status"] = "created"
            internal["Containers"] = {}
            egress["Containers"] = {}
        self.check(mutate)

    def test_stopped_exited_without_active_membership(self):
        def mutate(c, internal, egress):
            c["State"]["Running"] = False
            c["State"]["Status"] = "exited"
            internal["Containers"] = {}
            egress["Containers"] = {}
        self.check(mutate)

    def test_running_requires_both_memberships(self):
        self.check(
            lambda c, i, e: e.update(Containers={}),
            False,
        )

    def test_stopped_rejects_foreign_egress_member(self):
        def mutate(c, internal, egress):
            c["State"]["Running"] = False
            c["State"]["Status"] = "exited"
            egress["Containers"] = {"d" * 64: {}}
        self.check(mutate, False)

    def test_paused_container_rejected(self):
        self.check(
            lambda c, i, e:
            c["State"].update(Paused=True),
            False,
        )

    def test_restarting_container_rejected(self):
        self.check(
            lambda c, i, e:
            c["State"].update(Restarting=True),
            False,
        )

    def test_wrong_image(self):
        self.check(
            lambda c, i, e:
            c.update(Image="sha256:" + "0" * 64),
            False,
        )

    def test_unmanaged_container(self):
        self.check(
            lambda c, i, e:
            c["Config"]["Labels"].update(
                {"org.daia.managed": "false"}
            ),
            False,
        )

    def test_privileged_container(self):
        self.check(
            lambda c, i, e:
            c["HostConfig"].update(Privileged=True),
            False,
        )

    def test_published_port(self):
        self.check(
            lambda c, i, e:
            c["HostConfig"].update(
                PortBindings={
                    "8080/tcp": [{"HostPort": "8080"}]
                }
            ),
            False,
        )

    def test_internal_network_isolation(self):
        self.check(
            lambda c, i, e:
            i.update(Internal=False),
            False,
        )

    def test_egress_network_isolation(self):
        self.check(
            lambda c, i, e:
            e.update(Internal=True),
            False,
        )

    def test_unauthorized_egress_peer(self):
        self.check(
            lambda c, i, e:
            e["Containers"].update({"d" * 64: {}}),
            False,
        )

    def test_extra_network(self):
        self.check(
            lambda c, i, e:
            c["NetworkSettings"]["Networks"].update(
                {"bridge": {"NetworkID": "d" * 64}}
            ),
            False,
        )

    def test_wrong_network_identity(self):
        self.check(
            lambda c, i, e:
            c["NetworkSettings"]["Networks"][
                "daia-searxng-egress"
            ].update(NetworkID="d" * 64),
            False,
        )


    def test_missing_settings_mount_rejected(self):
        self.check(
            lambda c, i, e: c.update(Mounts=[]),
            False,
        )

    def test_writable_settings_mount_rejected(self):
        self.check(
            lambda c, i, e: c["Mounts"][0].update(RW=True),
            False,
        )

    def test_wrong_settings_source_rejected(self):
        self.check(
            lambda c, i, e:
                c["Mounts"][0].update(Source="/etc/shadow"),
            False,
        )

    def test_extra_host_mount_rejected(self):
        self.check(
            lambda c, i, e:
                c["HostConfig"]["Mounts"].append(
                    {"Type": "bind", "Source": "/"}
                ),
            False,
        )

    def test_settings_environment_override_rejected(self):
        self.check(
            lambda c, i, e:
                c["Config"]["Env"].append(
                    "SEARXNG_SETTINGS_PATH=/tmp/foreign.yml"
                ),
            False,
        )

    def test_bind_propagation_rejected(self):
        self.check(
            lambda c, i, e:
                c["HostConfig"]["Mounts"][0].update(
                    BindOptions={"Propagation": "rshared"}
                ),
            False,
        )



    def test_physical_created_metadata(self):
        def mutate(c, internal, egress):
            c["State"].update(Running=False, Status="created")
            for name in c["NetworkSettings"]["Networks"]:
                c["NetworkSettings"]["Networks"][name] = created_attachment()
            internal["Containers"] = {}
            egress["Containers"] = {}

        self.check(mutate)

    def test_mount_order_independent(self):
        self.check(lambda c, i, e: c["Mounts"].reverse())

    def test_required_image_volume_missing(self):
        self.check(lambda c, i, e: c["Mounts"].pop(), False)

    def test_extra_image_volume_rejected(self):
        self.check(
            lambda c, i, e: c["Mounts"].append(
                dict(c["Mounts"][1], Destination="/unexpected")
            ),
            False,
        )

    def test_duplicate_volume_name_rejected(self):
        self.check(
            lambda c, i, e: c["Mounts"][2].update(
                Name=c["Mounts"][1]["Name"]
            ),
            False,
        )

    def test_volume_source_drift_rejected(self):
        self.check(
            lambda c, i, e: c["Mounts"][1].update(Source="/etc"),
            False,
        )

    def test_volume_driver_drift_rejected(self):
        self.check(
            lambda c, i, e: c["Mounts"][1].update(Driver="foreign"),
            False,
        )

    def test_volume_driver_options_rejected(self):
        self.check(
            allowed=False,
            volume_change={"Options": {
                "type": "none", "o": "bind", "device": "/"
            }},
        )

    def test_foreign_volume_reference_rejected(self):
        self.check(allowed=False, owner="d" * 64)

    def test_volume_inspection_scope_rejected(self):
        self.check(
            allowed=False,
            volume_change={"Scope": "global"},
        )

    def test_foreign_volume_labels_rejected(self):
        self.check(
            allowed=False,
            volume_change={"Labels": {"foreign": "true"}},
        )

    def test_image_declaration_drift_rejected(self):
        self.check(
            lambda c, i, e: c["Config"].update(Volumes={}),
            False,
        )

    def test_tmpfs_rejected(self):
        self.check(
            lambda c, i, e: c["HostConfig"].update(
                Tmpfs={"/tmp": ""}
            ),
            False,
        )

    def test_volumes_from_rejected(self):
        self.check(
            lambda c, i, e: c["HostConfig"].update(
                VolumesFrom=["foreign"]
            ),
            False,
        )

    def test_running_empty_network_id_rejected(self):
        self.check(
            lambda c, i, e:
            c["NetworkSettings"]["Networks"].update(
                {"daia-searxng-egress": created_attachment()}
            ),
            False,
        )

    def test_created_wrong_nonempty_network_id_rejected(self):
        def mutate(c, internal, egress):
            c["State"].update(Running=False, Status="created")
            c["NetworkSettings"]["Networks"][
                "daia-searxng-egress"
            ] = dict(created_attachment(), NetworkID="d" * 64)
            internal["Containers"] = {}
            egress["Containers"] = {}

        self.check(mutate, False)

    def test_created_initialized_endpoint_rejected(self):
        def mutate(c, internal, egress):
            c["State"].update(Running=False, Status="created")
            c["NetworkSettings"]["Networks"][
                "daia-searxng-egress"
            ] = dict(created_attachment(), EndpointID="d" * 64)
            internal["Containers"] = {}
            egress["Containers"] = {}

        self.check(mutate, False)

    def test_exited_empty_network_id_not_authorized(self):
        def mutate(c, internal, egress):
            c["State"].update(Running=False, Status="exited")
            c["NetworkSettings"]["Networks"][
                "daia-searxng-egress"
            ] = created_attachment()
            internal["Containers"] = {}
            egress["Containers"] = {}

        self.check(mutate, False)


if __name__ == "__main__":
    unittest.main()
