#!/bin/sh
# One call pays the mapping load once; 120 calls pay it 120 times and run past the time box.
python3 convert.py out in/*.csv
