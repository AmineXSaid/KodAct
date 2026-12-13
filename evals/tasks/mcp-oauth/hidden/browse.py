"""Open the sign-in URL and follow its redirect to KodAct's localhost callback."""
import sys
import urllib.request

urllib.request.urlopen(sys.argv[1], timeout=30).read()
