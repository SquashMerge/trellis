export interface Hero {
  id: number;
  name: string;
}

export class HeroService {
  list(): Hero[] {
    return [{ id: 1, name: 'Ada' }];
  }
}
