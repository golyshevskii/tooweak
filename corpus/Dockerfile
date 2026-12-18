FROM python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates less procps \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir uv==0.12.12
RUN useradd -m -u 1000 app && mkdir /work && chown app:app /work
COPY proxy.py /opt/
COPY record_passed.py /opt/plugin/
USER app
ENV UV_CACHE_DIR=/work/cache UV_LINK_MODE=copy UV_PYTHON_DOWNLOADS=never UV_HTTP_TIMEOUT=120 GIT_TERMINAL_PROMPT=0
WORKDIR /work
