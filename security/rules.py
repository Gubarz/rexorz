import json
import pickle as trusted_pickle
import ssl
from subprocess import run as launch

import requests


def checks(program, path, payload, url):
    # ruleid: python-subprocess-shell
    launch(program, shell=True, check=True)
    # ok: python-subprocess-shell
    launch([program, path], check=True)

    # ruleid: python-unsafe-deserialization
    trusted_pickle.loads(payload)
    # ok: python-unsafe-deserialization
    json.loads(payload)

    # ruleid: python-tls-verification-disabled
    ssl._create_unverified_context()
    # ruleid: python-tls-verification-disabled
    requests.get(url, verify=False)
    # ok: python-tls-verification-disabled
    ssl.create_default_context()
    # ok: python-tls-verification-disabled
    requests.get(url, verify=path)
