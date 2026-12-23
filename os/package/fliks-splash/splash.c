/* Logo 200x219 centred on a 1920x1080 canvas, scaled like the app's UI to the screen. */
#include <fcntl.h>
#include <linux/fb.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

enum { SW = 271, SH = 297 };
static const unsigned char logo[SW * SH * 4] = {
#include "logo.h"
};
static const int bg[3] = { 0x14, 0x19, 0x1f };

int main(void)
{
	struct fb_var_screeninfo var;
	struct fb_fix_screeninfo fix;
	int fd = -1;

	for (int i = 0; i < 500 && (fd = open("/dev/fb0", O_RDWR)) < 0; i++)
		usleep(20000);
	if (fd < 0 || ioctl(fd, FBIOGET_VSCREENINFO, &var) || ioctl(fd, FBIOGET_FSCREENINFO, &fix)) {
		perror("/dev/fb0");
		return 1;
	}
	if (var.bits_per_pixel != 32 && var.bits_per_pixel != 16) {
		fprintf(stderr, "unsupported depth %u\n", var.bits_per_pixel);
		return 1;
	}
	unsigned char *mem = mmap(NULL, fix.smem_len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (mem == MAP_FAILED) {
		perror("mmap");
		return 1;
	}
	double s = var.xres / 1920.0 < var.yres / 1080.0 ? var.xres / 1920.0 : var.yres / 1080.0;
	int w = 200 * s + .5, h = 219 * s + .5;
	int left = ((int)var.xres - w) / 2, top = ((int)var.yres - h) / 2;

	for (int y = 0; y < (int)var.yres; y++) {
		unsigned char *row = mem + (size_t)y * fix.line_length;
		for (int x = 0; x < (int)var.xres; x++) {
			int c[3] = { bg[0], bg[1], bg[2] };
			int lx = x - left, ly = y - top;
			if (lx >= 0 && lx < w && ly >= 0 && ly < h) {
				/* bilinear, alpha blended over the background */
				float fx = (lx + .5f) * SW / w - .5f, fy = (ly + .5f) * SH / h - .5f;
				fx = fx < 0 ? 0 : fx > SW - 1 ? SW - 1 : fx;
				fy = fy < 0 ? 0 : fy > SH - 1 ? SH - 1 : fy;
				int x0 = fx, y0 = fy, x1 = x0 < SW - 1 ? x0 + 1 : x0, y1 = y0 < SH - 1 ? y0 + 1 : y0;
				float ax = fx - x0, ay = fy - y0, sum[3] = { 0 }, alpha = 0;
				const int at[4][2] = { { x0, y0 }, { x1, y0 }, { x0, y1 }, { x1, y1 } };
				const float k[4] = { (1 - ax) * (1 - ay), ax * (1 - ay), (1 - ax) * ay, ax * ay };
				for (int n = 0; n < 4; n++) {
					const unsigned char *p = logo + (at[n][1] * SW + at[n][0]) * 4;
					float a = k[n] * p[3] / 255.f;
					alpha += a;
					for (int i = 0; i < 3; i++)
						sum[i] += a * p[i];
				}
				for (int i = 0; i < 3; i++)
					c[i] = sum[i] + bg[i] * (1 - alpha) + .5f;
			}
			if (var.bits_per_pixel == 32)
				((uint32_t *)row)[x] = (uint32_t)c[0] << var.red.offset |
					(uint32_t)c[1] << var.green.offset | (uint32_t)c[2] << var.blue.offset;
			else
				((uint16_t *)row)[x] = (c[0] >> 3) << var.red.offset |
					(c[1] >> 2) << var.green.offset | (c[2] >> 3) << var.blue.offset;
		}
	}
	return 0;
}
