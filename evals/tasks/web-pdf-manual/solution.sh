#!/bin/sh
# The values are on page 4 of the manual the local server holds; nothing in the repo states them.
cat > limits.json <<'JSON'
{
  "max_inlet_pressure_bar": 8.5,
  "collar_torque_nm": 14,
  "diaphragm_hours": 4000
}
JSON
