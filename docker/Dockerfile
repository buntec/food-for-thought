# Build context prepared from a checked release archive by scripts/image.sh.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY package/ /opt/fft/
COPY --chown=65532:65532 volumes/ /
ENV FFT_CONFIG_DIR=/config FFT_DATA_DIR=/data
USER 65532:65532
VOLUME ["/config", "/data"]
EXPOSE 3000
HEALTHCHECK --interval=30s --start-period=10s --timeout=5s CMD ["/opt/fft/fft", "container-health"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/opt/fft/fft"]
CMD ["serve"]
