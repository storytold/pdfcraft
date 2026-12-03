/* Measure the calibration mark in the actual PWG raster rows (CUPS' native reader). */
#include <cups/raster.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc != 2) return 1;
    int fd = open(argv[1], O_RDONLY);
    if (fd < 0) return 2;
    cups_raster_t *r = cupsRasterOpen(fd, CUPS_RASTER_READ);
    cups_page_header2_t h;
    if (!r || !cupsRasterReadHeader2(r, &h)) return 3;
    if (!h.HWResolution[0] || h.cupsBitsPerColor != 8 || h.cupsNumColors != 3 ||
        h.cupsColorOrder != CUPS_ORDER_CHUNKED || h.cupsWidth > 20000 ||
        h.cupsHeight > 20000 || h.cupsBytesPerLine < 3*h.cupsWidth ||
        h.cupsBytesPerLine > 200000) {
        fprintf(stderr, "Unsupported raster: %ux%u bpc %u colors %u space %u\n",
            h.cupsWidth,h.cupsHeight,h.cupsBitsPerColor,h.cupsNumColors,h.cupsColorSpace);
        return 4;
    }
    unsigned char *buf = malloc(h.cupsBytesPerLine);
    if (!buf) return 5;
    unsigned widest=0;
    for (unsigned y=0; y<h.cupsHeight; ++y) {
        if (cupsRasterReadPixels(r, buf, h.cupsBytesPerLine) != h.cupsBytesPerLine) return 6;
        unsigned first=h.cupsWidth, last=0;
        for (unsigned x=0; x<h.cupsWidth; ++x) {
            unsigned char *rgb=buf+3*x;
            if (rgb[0]>180 && rgb[1]<80 && rgb[2]<80) {
                if (first==h.cupsWidth) first=x;
                last=x;
            }
        }
        if (first<h.cupsWidth && last-first+1>widest) widest=last-first+1;
    }
    unsigned dpi=h.HWResolution[0];
    if (!widest || cupsRasterReadHeader2(r,&h)) return 7;
    printf("%.5f\n", widest*25.4/(double)dpi);
    free(buf);
    cupsRasterClose(r);
    close(fd);
    return 0;
}
