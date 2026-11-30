FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    iverilog yosys verilator g++ make python3 && rm -rf /var/lib/apt/lists/*
