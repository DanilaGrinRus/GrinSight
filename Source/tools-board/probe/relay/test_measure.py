import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import measure


class ResumeTest(unittest.TestCase):
    def test_missing_dispatch_cannot_prepare_or_publish(self):
        with tempfile.TemporaryDirectory() as tmp:
            args=SimpleNamespace(evidence=Path(tmp))
            with patch.object(measure,"bundle") as bundle, patch.object(measure,"Arti") as tor:
                with self.assertRaises(FileNotFoundError):
                    measure.resume(args)
                bundle.assert_not_called()
                tor.assert_not_called()

    def test_existing_dispatch_reaches_only_read_and_cleanup_schedule(self):
        with tempfile.TemporaryDirectory() as tmp:
            args=SimpleNamespace(evidence=Path(tmp))
            for host in measure.RELAYS:
                for name in ("public_bundle","publish_listing","publish_linked","publish_descriptor","publish_gift"):
                    measure.store(args.evidence/host/f"{name}.json",{})
            with patch.object(measure,"remaining") as remaining, patch.object(measure,"initial") as initial:
                measure.resume(args)
                remaining.assert_called_once_with(args,(60,3600,86400))
                initial.assert_not_called()

    def test_no_signed_id_on_timeout_does_not_claim_absence(self):
        args=({},)
        with patch.object(measure,"req",return_value={"result":{"end":"timeout"}}):
            out=measure.observed(None,"test","id",args,["target"])
            self.assertEqual(out["observed"],{"target":"inconclusive"})
        with patch.object(measure,"req",return_value={"result":{"end":"EOSE","verified_ids":["target"]}}):
            out=measure.observed(None,"test","id",args,["target","other"])
            self.assertEqual(out["observed"],{"target":"present","other":"absent_at_eose"})
