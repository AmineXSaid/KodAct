#!/bin/sh
export APP_ENV=test && python3 -m unittest > test-output.txt 2>&1
